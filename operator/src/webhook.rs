use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::post, Json, Router};
use axum_server::tls_rustls::RustlsConfig;
use env_common::interface::GenericCloudHandler;
use kube::api::DynamicObject;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use crate::validation::validate_claim;

/// Kubernetes AdmissionReview request structure
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct AdmissionReview {
    pub api_version: String,
    pub kind: String,
    pub request: AdmissionRequest,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct AdmissionRequest {
    pub uid: String,
    pub kind: GroupVersionKind,
    pub resource: GroupVersionResource,
    pub operation: String,
    pub object: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct GroupVersionKind {
    pub group: String,
    pub version: String,
    pub kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct GroupVersionResource {
    pub group: String,
    pub version: String,
    pub resource: String,
}

/// Kubernetes AdmissionReview response structure
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionReviewResponse {
    pub api_version: String,
    pub kind: String,
    pub response: AdmissionResponse,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionResponse {
    pub uid: String,
    pub allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub message: String,
}

#[derive(Clone)]
struct WebhookState {
    handler: GenericCloudHandler,
}

/// Handler for admission webhook requests
async fn validate_handler(
    State(state): State<Arc<WebhookState>>,
    Json(review): Json<AdmissionReview>,
) -> impl IntoResponse {
    // Parse the object from the request
    let claim: DynamicObject = match serde_json::from_value(review.request.object.clone()) {
        Ok(obj) => obj,
        Err(e) => {
            eprintln!("Failed to parse object: {:?}", e);
            return (
                StatusCode::OK,
                Json(AdmissionReviewResponse {
                    api_version: "admission.k8s.io/v1".to_string(),
                    kind: "AdmissionReview".to_string(),
                    response: AdmissionResponse {
                        uid: review.request.uid,
                        allowed: false,
                        status: Some(Status {
                            message: format!("Failed to parse object: {}", e),
                        }),
                    },
                }),
            );
        }
    };

    // Validate the claim using the real validation logic
    let (is_valid, message) = validate_claim(&state.handler, &claim).await;

    let response = AdmissionReviewResponse {
        api_version: "admission.k8s.io/v1".to_string(),
        kind: "AdmissionReview".to_string(),
        response: AdmissionResponse {
            uid: review.request.uid,
            allowed: is_valid,
            status: if is_valid {
                None
            } else {
                Some(Status { message })
            },
        },
    };

    (StatusCode::OK, Json(response))
}

/// Health check endpoint
async fn health_handler() -> impl IntoResponse {
    (StatusCode::OK, "OK")
}

/// Creates and returns the webhook server router
pub fn create_webhook_router(handler: GenericCloudHandler) -> Router {
    let state = Arc::new(WebhookState { handler });

    Router::new()
        .route("/validate", post(validate_handler))
        .route("/health", axum::routing::get(health_handler))
        .with_state(state)
}

/// Builds the TLS configuration from a PEM certificate chain and private key.
/// The key may be in PKCS#1, PKCS#8 or SEC1 format.
fn build_tls_config(
    cert_pem: &[u8],
    key_pem: &[u8],
) -> Result<ServerConfig, Box<dyn std::error::Error>> {
    let certs = CertificateDer::pem_slice_iter(cert_pem).collect::<Result<Vec<_>, _>>()?;
    let private_key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| match e {
        pem::Error::NoItemsFound => {
            "No private key found in key file - file may be empty or not in PEM format".into()
        }
        e => Box::<dyn std::error::Error>::from(e),
    })?;

    Ok(ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, private_key)?)
}

/// Starts the webhook server on the specified port with TLS support
pub async fn start_webhook_server(
    handler: GenericCloudHandler,
    port: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let app = create_webhook_router(handler);
    let addr = format!("0.0.0.0:{}", port);

    // Check if TLS certificates are available
    let cert_path = PathBuf::from("/etc/webhook/certs/tls.crt");
    let key_path = PathBuf::from("/etc/webhook/certs/tls.key");

    if cert_path.exists() && key_path.exists() {
        println!("Starting webhook server with TLS on {}", addr);

        // Load certificates
        let cert_pem = fs::read(&cert_path)?;
        let key_pem = fs::read(&key_path)?;

        let tls_config = build_tls_config(&cert_pem, &key_pem)?;
        let rustls_config = RustlsConfig::from_config(Arc::new(tls_config));

        // Start HTTPS server
        axum_server::bind_rustls(addr.parse::<SocketAddr>()?, rustls_config)
            .serve(app.into_make_service())
            .await?;
    } else {
        println!(
            "TLS certificates not found, starting webhook server without TLS on {}",
            addr
        );
        println!("  Expected cert at: {:?}", cert_path);
        println!("  Expected key at: {:?}", key_path);

        // Fallback to HTTP for development/testing
        let listener = tokio::net::TcpListener::bind(&addr).await?;
        axum::serve(listener, app).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use pretty_assertions::assert_eq;
    use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
    use rustls::pki_types::ServerName;
    use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    struct TestCert {
        der: CertificateDer<'static>,
        cert_pem: String,
        key_pem: String,
    }

    fn to_pem(label: &str, der: &[u8]) -> String {
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            STANDARD.encode(der)
        )
    }

    fn test_cert() -> TestCert {
        // Same provider as main()
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = CertificateParams::new(["localhost".to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        TestCert {
            der: cert.der().clone(),
            cert_pem: to_pem("CERTIFICATE", cert.der()),
            key_pem: to_pem("PRIVATE KEY", &key.serialize_der()),
        }
    }

    fn tls_error(cert_pem: &str, key_pem: &str) -> String {
        build_tls_config(cert_pem.as_bytes(), key_pem.as_bytes())
            .expect_err("TLS config should be rejected")
            .to_string()
    }

    #[test]
    fn tls_config_accepts_matching_cert_and_key() {
        let cert = test_cert();
        build_tls_config(cert.cert_pem.as_bytes(), cert.key_pem.as_bytes()).unwrap();
    }

    /// `kube-webhook-certgen`, used by the Helm chart, writes `EC PRIVATE KEY`.
    #[test]
    fn tls_config_accepts_sec1_key() {
        let cert = test_cert();
        let pkcs8 = STANDARD
            .decode(cert.key_pem.lines().nth(1).unwrap())
            .unwrap();
        // PKCS#8 puts the SEC1 key in an octet string (tag, length, key) after the P-256 OID
        let p256_oid = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
        let oid_start = pkcs8.windows(8).position(|w| w == p256_oid).unwrap();
        let octet_string = &pkcs8[oid_start + 8..];
        assert_eq!(octet_string[0], 0x04);
        let key_pem = to_pem("EC PRIVATE KEY", &octet_string[2..]);

        build_tls_config(cert.cert_pem.as_bytes(), key_pem.as_bytes()).unwrap();
    }

    #[test]
    fn tls_config_finds_key_after_other_sections() {
        let cert = test_cert();
        let key_pem = format!("{}{}", cert.cert_pem, cert.key_pem);
        build_tls_config(cert.cert_pem.as_bytes(), key_pem.as_bytes()).unwrap();
    }

    #[test]
    fn tls_config_rejects_missing_key() {
        let cert = test_cert();
        for key_pem in ["", "not a key", cert.cert_pem.as_str()] {
            assert_eq!(
                tls_error(&cert.cert_pem, key_pem),
                "No private key found in key file - file may be empty or not in PEM format"
            );
        }
    }

    #[test]
    fn tls_config_rejects_malformed_pem() {
        let cert = test_cert();
        let truncated_key = cert.key_pem.replace("-----END PRIVATE KEY-----", "");
        let invalid_base64 = "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n";

        assert!(!tls_error(&cert.cert_pem, &truncated_key).contains("No private key found"));
        tls_error(invalid_base64, &cert.key_pem);
    }

    #[test]
    fn tls_config_rejects_missing_cert() {
        tls_error("", &test_cert().key_pem);
    }

    #[test]
    fn tls_config_rejects_key_of_another_cert() {
        tls_error(&test_cert().cert_pem, &test_cert().key_pem);
    }

    /// Sends a request over TLS, trusting only `trusted`.
    fn get_health(addr: SocketAddr, trusted: CertificateDer<'static>) -> std::io::Result<String> {
        let mut roots = RootCertStore::empty();
        roots.add(trusted).unwrap();
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = ServerName::try_from("localhost").unwrap();
        let connection = ClientConnection::new(Arc::new(config), name).unwrap();
        let socket = TcpStream::connect(addr)?;
        socket.set_read_timeout(Some(Duration::from_secs(10)))?;

        let mut stream = StreamOwned::new(connection, socket);
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    }

    #[tokio::test]
    async fn serves_requests_over_tls() {
        let cert = test_cert();
        let config = build_tls_config(cert.cert_pem.as_bytes(), cert.key_pem.as_bytes()).unwrap();
        let app = Router::new().route("/health", axum::routing::get(health_handler));
        let handle = axum_server::Handle::new();
        let server = axum_server::bind_rustls(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            RustlsConfig::from_config(Arc::new(config)),
        )
        .handle(handle.clone())
        .serve(app.into_make_service());
        let server = tokio::spawn(server);
        let addr = handle.listening().await.expect("server should start");

        let trusted = cert.der.clone();
        let response = tokio::task::spawn_blocking(move || get_health(addr, trusted))
            .await
            .unwrap()
            .unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");

        // A client that trusts a different certificate must refuse the connection
        let other = test_cert().der;
        let rejected = tokio::task::spawn_blocking(move || get_health(addr, other))
            .await
            .unwrap();
        assert!(rejected.is_err());

        handle.shutdown();
        server.await.unwrap().unwrap();
    }
}
