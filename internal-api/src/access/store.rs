//! The access table: one entitlements item per user, written by the Cognito
//! pre token generation trigger, and the access and exchange Rego authz rules,
//! written by Terraform. The API only reads it.
//!
//! Production uses `DynamoAccessStore` (AWS builds only); tests substitute
//! `memory::MemoryAccessStore` so nothing touches the network.

use anyhow::Result;
use futures::future::BoxFuture;
use std::collections::BTreeMap;

/// The trigger's entitlements item for one user, as stored. Freshness is
/// judged by the caller (see `AccessConfig::is_fresh`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Entitlements {
    /// Account id -> permission set names.
    pub accounts: BTreeMap<String, Vec<String>>,
    /// Epoch seconds of the trigger's last successful lookup.
    pub updated_at: i64,
    /// The trigger's TTL (epoch seconds, also the table's TTL attribute);
    /// `None` on items written before the trigger set one.
    pub expires_at: Option<i64>,
}

/// A authz item: the access authz (`PK = AUTHZ#access`) or the token
/// exchange authz (`PK = AUTHZ#exchange`), both with `SK = CURRENT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthzItem {
    pub rego: String,
    /// When Terraform last changed the text (RFC 3339); only logged.
    pub updated_at: String,
}

/// Reads of the access table. Object safe so the router can hold one behind
/// an `Arc<dyn AccessStore>` and tests can swap in a fake.
pub(crate) trait AccessStore: Send + Sync {
    fn get_entitlements<'a>(
        &'a self,
        username: &'a str,
    ) -> BoxFuture<'a, Result<Option<Entitlements>>>;
    fn get_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>>;
    fn get_exchange_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>>;
    fn get_publish_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>>;
}

#[cfg(feature = "aws")]
pub(crate) use dynamo::DynamoAccessStore;

#[cfg(feature = "aws")]
mod dynamo {
    use super::*;
    use anyhow::{anyhow, Context};
    use aws_sdk_dynamodb::types::AttributeValue;
    use std::collections::HashMap;

    /// Partition key prefix for every item of one user.
    const USER_PK_PREFIX: &str = "USER#";
    /// Sort key of the entitlements item.
    const ENTITLEMENTS_SK: &str = "ENTITLEMENTS";
    const AUTHZ_PK: &str = "AUTHZ#access";
    const EXCHANGE_AUTHZ_PK: &str = "AUTHZ#exchange";
    const PUBLISH_AUTHZ_PK: &str = "AUTHZ#publish";
    const AUTHZ_SK: &str = "CURRENT";

    type Item = HashMap<String, AttributeValue>;

    pub(crate) struct DynamoAccessStore {
        client: aws_sdk_dynamodb::Client,
        table: String,
    }

    impl DynamoAccessStore {
        /// Build a client for `table` in `region`. The table lives in the
        /// primary region only, so secondary-region Lambdas must pass the
        /// table's region rather than rely on their own. `None` uses the
        /// default provider chain (the Lambda's region).
        pub(crate) async fn new(table: String, region: Option<String>) -> Self {
            let mut loader = aws_config::defaults(aws_config::BehaviorVersion::latest());
            if let Some(region) = region {
                loader = loader.region(aws_config::Region::new(region));
            }
            let config = loader.load().await;
            DynamoAccessStore {
                client: aws_sdk_dynamodb::Client::new(&config),
                table,
            }
        }

        async fn get_item(&self, pk: String, sk: &str) -> Result<Option<Item>> {
            let key = HashMap::from([
                ("PK".to_string(), AttributeValue::S(pk)),
                ("SK".to_string(), AttributeValue::S(sk.to_string())),
            ]);
            let output = self
                .client
                .get_item()
                .table_name(&self.table)
                .set_key(Some(key))
                .send()
                .await
                .map_err(|e| anyhow!("{}", aws_sdk_dynamodb::error::DisplayErrorContext(e)))?;
            Ok(output.item)
        }

        async fn get_authz_item(&self, pk: &str, label: &str) -> Result<Option<AuthzItem>> {
            self.get_item(pk.to_string(), AUTHZ_SK)
                .await
                .with_context(|| format!("reading {}", label))?
                .as_ref()
                .map(parse_authz)
                .transpose()
                .with_context(|| format!("parsing {} item", label))
        }
    }

    fn number(item: &Item, name: &str) -> Result<i64> {
        let raw = item
            .get(name)
            .and_then(|v| v.as_n().ok())
            .ok_or_else(|| anyhow!("missing number attribute '{}'", name))?;
        raw.parse::<i64>()
            .or_else(|_| raw.parse::<f64>().map(|f| f as i64))
            .map_err(|_| anyhow!("attribute '{}' is not a number: {}", name, raw))
    }

    fn string(item: &Item, name: &str) -> Result<String> {
        item.get(name)
            .and_then(|v| v.as_s().ok())
            .cloned()
            .ok_or_else(|| anyhow!("missing string attribute '{}'", name))
    }

    pub(super) fn parse_entitlements(item: &Item) -> Result<Entitlements> {
        let mut accounts = BTreeMap::new();
        if let Some(map) = item.get("accounts") {
            let map = map
                .as_m()
                .map_err(|_| anyhow!("attribute 'accounts' is not a map"))?;
            for (account, sets) in map {
                let sets = sets
                    .as_l()
                    .map_err(|_| anyhow!("accounts['{}'] is not a list", account))?;
                let names: Vec<String> = sets
                    .iter()
                    .filter_map(|s| s.as_s().ok().cloned())
                    .filter(|s| !s.is_empty())
                    .collect();
                accounts.insert(account.clone(), names);
            }
        }
        let expires_at = match item.get("expires_at") {
            None => None,
            Some(_) => Some(number(item, "expires_at")?),
        };
        Ok(Entitlements {
            accounts,
            updated_at: number(item, "updated_at")?,
            expires_at,
        })
    }

    pub(super) fn parse_authz(item: &Item) -> Result<AuthzItem> {
        Ok(AuthzItem {
            rego: string(item, "rego")?,
            updated_at: string(item, "updated_at")?,
        })
    }

    impl AccessStore for DynamoAccessStore {
        fn get_entitlements<'a>(
            &'a self,
            username: &'a str,
        ) -> BoxFuture<'a, Result<Option<Entitlements>>> {
            Box::pin(async move {
                self.get_item(format!("{}{}", USER_PK_PREFIX, username), ENTITLEMENTS_SK)
                    .await
                    .context("reading entitlements")?
                    .as_ref()
                    .map(parse_entitlements)
                    .transpose()
                    .context("parsing entitlements item")
            })
        }

        fn get_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>> {
            Box::pin(self.get_authz_item(AUTHZ_PK, "access authz"))
        }

        fn get_exchange_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>> {
            Box::pin(self.get_authz_item(EXCHANGE_AUTHZ_PK, "exchange authz"))
        }

        fn get_publish_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>> {
            Box::pin(self.get_authz_item(PUBLISH_AUTHZ_PK, "publish authz"))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn entitlements_item_is_parsed_from_the_contract_shape() {
            let item = HashMap::from([
                ("PK".to_string(), AttributeValue::S("USER#IDP_alice".into())),
                ("SK".to_string(), AttributeValue::S("ENTITLEMENTS".into())),
                (
                    "accounts".to_string(),
                    AttributeValue::M(HashMap::from([
                        (
                            "222222222222".to_string(),
                            AttributeValue::L(vec![AttributeValue::S("PowerUserAccess".into())]),
                        ),
                        (
                            "111111111111".to_string(),
                            AttributeValue::L(vec![
                                AttributeValue::S("ReadOnlyAccess".into()),
                                AttributeValue::S("DeveloperAccess".into()),
                            ]),
                        ),
                    ])),
                ),
                (
                    "updated_at".to_string(),
                    AttributeValue::N("1795180900".into()),
                ),
                (
                    "source".to_string(),
                    AttributeValue::S("identity_center".into()),
                ),
            ]);
            let parsed = parse_entitlements(&item).unwrap();
            assert_eq!(parsed.updated_at, 1795180900);
            assert_eq!(parsed.expires_at, None);

            let mut with_ttl = item.clone();
            with_ttl.insert(
                "expires_at".to_string(),
                AttributeValue::N("1795270900".into()),
            );
            assert_eq!(
                parse_entitlements(&with_ttl).unwrap().expires_at,
                Some(1795270900)
            );
            with_ttl.insert("expires_at".to_string(), AttributeValue::S("soon".into()));
            assert!(parse_entitlements(&with_ttl).is_err());
            assert_eq!(parsed.accounts["222222222222"], vec!["PowerUserAccess"]);
            assert_eq!(
                parsed.accounts["111111111111"],
                vec!["ReadOnlyAccess", "DeveloperAccess"]
            );

            let mut no_time = item.clone();
            no_time.remove("updated_at");
            assert!(parse_entitlements(&no_time).is_err());
        }

        #[test]
        fn authz_item_is_parsed_from_the_contract_shape() {
            let item = HashMap::from([
                ("PK".to_string(), AttributeValue::S("AUTHZ#access".into())),
                ("SK".to_string(), AttributeValue::S("CURRENT".into())),
                (
                    "rego".to_string(),
                    AttributeValue::S("package infraweave.access".into()),
                ),
                (
                    "updated_at".to_string(),
                    AttributeValue::S("2026-12-11T13:45:07Z".into()),
                ),
            ]);
            let authz = parse_authz(&item).unwrap();
            assert_eq!(authz.rego, "package infraweave.access");
            assert_eq!(authz.updated_at, "2026-12-11T13:45:07Z");

            let mut no_rego = item.clone();
            no_rego.remove("rego");
            assert!(parse_authz(&no_rego).is_err());
        }
    }
}

/// In-memory store for tests.
#[cfg(test)]
pub(crate) mod memory {
    use super::*;
    use anyhow::anyhow;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    pub(crate) struct MemoryAccessStore {
        entitlements: Mutex<HashMap<String, Entitlements>>,
        authz: Mutex<Option<AuthzItem>>,
        exchange_authz: Mutex<Option<AuthzItem>>,
        publish_authz: Mutex<Option<AuthzItem>>,
        /// Every call fails, as a table outage would.
        pub fail: AtomicBool,
        pub entitlement_reads: AtomicUsize,
        pub authz_reads: AtomicUsize,
    }

    impl MemoryAccessStore {
        pub(crate) fn set_entitlements(&self, username: &str, entitlements: Entitlements) {
            self.entitlements
                .lock()
                .unwrap()
                .insert(username.to_string(), entitlements);
        }

        pub(crate) fn set_authz(&self, authz: Option<AuthzItem>) {
            *self.authz.lock().unwrap() = authz;
        }

        pub(crate) fn set_exchange_authz(&self, authz: Option<AuthzItem>) {
            *self.exchange_authz.lock().unwrap() = authz;
        }

        pub(crate) fn set_publish_authz(&self, authz: Option<AuthzItem>) {
            *self.publish_authz.lock().unwrap() = authz;
        }

        fn check(&self) -> Result<()> {
            if self.fail.load(Ordering::SeqCst) {
                Err(anyhow!("simulated table outage"))
            } else {
                Ok(())
            }
        }
    }

    impl AccessStore for MemoryAccessStore {
        fn get_entitlements<'a>(
            &'a self,
            username: &'a str,
        ) -> BoxFuture<'a, Result<Option<Entitlements>>> {
            Box::pin(async move {
                self.check()?;
                self.entitlement_reads.fetch_add(1, Ordering::SeqCst);
                Ok(self.entitlements.lock().unwrap().get(username).cloned())
            })
        }

        fn get_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>> {
            Box::pin(async move {
                self.check()?;
                self.authz_reads.fetch_add(1, Ordering::SeqCst);
                Ok(self.authz.lock().unwrap().clone())
            })
        }

        fn get_exchange_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>> {
            Box::pin(async move {
                self.check()?;
                Ok(self.exchange_authz.lock().unwrap().clone())
            })
        }

        fn get_publish_authz(&self) -> BoxFuture<'_, Result<Option<AuthzItem>>> {
            Box::pin(async move {
                self.check()?;
                Ok(self.publish_authz.lock().unwrap().clone())
            })
        }
    }
}
