mod test_promote_stack {
    use anyhow::anyhow;
    use env_defs::ModuleResp;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;
    use tokio::test;

    use crate::{
        interface::{GenericCloudHandler, TestCloudProvider},
        logic::promote_stack,
    };

    #[test]
    async fn error_get_stack_version_from_track() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| Err(anyhow!("ERROR-INITIAL")));

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0",
            "stable",
            None,
        )
        .await;
        assert!(result.is_err(), "Should return error");
        let err = result.unwrap_err();
        assert_eq!(
            err.to_string(),
            "unable to query for my-mod@1.0.0-alpha in track: alpha: ERROR-INITIAL"
        )
    }

    #[test]
    async fn error_get_stack_version_from_to_track() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| {
                if _t == "alpha" {
                    Ok(Some(ModuleResp {
                        module: _m.to_string(),
                        track: _t.to_string(),
                        version: _v.to_string(),
                        ..Default::default()
                    }))
                } else {
                    Err(anyhow!("ERROR-SECOND"))
                }
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0",
            "stable",
            None,
        )
        .await;
        assert!(result.is_err(), "Should return error");
        let err = result.unwrap_err();
        assert_eq!(
            err.to_string(),
            "unable to query for my-mod@1.0.0 in track: stable: ERROR-SECOND"
        )
    }

    #[test]
    async fn missing_from() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| Ok(None));

        let handler: GenericCloudHandler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0",
            "stable",
            None,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            err.to_string(),
            "can't find stack to promote: my-mod@1.0.0-alpha in track: alpha"
        );
    }

    #[test]
    async fn is_deprecated() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| {
                Ok(Some(ModuleResp {
                    module: _m.to_string(),
                    track: _t.to_string(),
                    version: _v.to_string(),
                    deprecated: true,
                    ..Default::default()
                }))
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0",
            "stable",
            None,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            err.to_string(),
            "source stack my-mod@1.0.0-alpha in track: alpha is deprecated!"
        );
    }

    #[test]
    async fn already_in_track() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| {
                if _t == "alpha" {
                    Ok(Some(ModuleResp {
                        module: _m.to_string(),
                        track: _t.to_string(),
                        version: _v.to_string(),
                        ..Default::default()
                    }))
                } else {
                    Ok(Some(ModuleResp {
                        module: _m.to_string(),
                        track: _t.to_string(),
                        version: _v.to_string(),
                        ..Default::default()
                    }))
                }
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0",
            "stable",
            None,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            err.to_string(),
            "there is already a version: my-mod@1.0.0 in track: stable"
        );
    }

    #[test]
    async fn wrong_to_version_for_stable() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| {
                if _t == "alpha" {
                    Ok(Some(ModuleResp {
                        module: _m.to_string(),
                        track: _t.to_string(),
                        version: _v.to_string(),
                        ..Default::default()
                    }))
                } else {
                    Ok(None)
                }
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0-beta",
            "stable",
            None,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            &err.to_string()[0..56],
            "Track 'stable' must match the pre-release version 'beta'"
        );
    }

    #[test]
    async fn error_get_latest_version() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| {
                if _t == "alpha" {
                    Ok(Some(ModuleResp {
                        module: _m.to_string(),
                        track: _t.to_string(),
                        version: _v.to_string(),
                        ..Default::default()
                    }))
                } else {
                    Ok(None)
                }
            });
        mock.expect_get_latest_stack_version()
            .returning(|_m: &str, _t: &str| Err(anyhow!("ERROR-LATEST")));

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0",
            "stable",
            None,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            &err.to_string(),
            "unable to get latest version for my-mod in track stable: ERROR-LATEST"
        );
    }

    #[test]
    async fn to_version_to_track_missmatch() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_stack_version()
            .returning(|_m: &str, _t: &str, _v: &str| {
                if _t == "alpha" {
                    Ok(Some(ModuleResp {
                        module: _m.to_string(),
                        track: _t.to_string(),
                        version: _v.to_string(),
                        ..Default::default()
                    }))
                } else {
                    Ok(None)
                }
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = promote_stack(
            &handler,
            "my-mod",
            "1.0.0-alpha",
            "alpha",
            "1.0.0-beta",
            "rc",
            None,
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            &err.to_string()[0..52],
            "Track 'rc' must match the pre-release version 'beta'"
        );
    }
}

mod test_compare_with_latest_version {
    use env_defs::ModuleResp;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;
    use tokio::test;

    use crate::{
        interface::{GenericCloudHandler, TestCloudProvider},
        logic::api_stack::compare_with_latest_version,
    };

    #[test]
    async fn error_equal_version() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_latest_stack_version()
            .returning(|_m: &str, _t: &str| {
                Ok(Some(ModuleResp {
                    version: "1.1.0".to_string(),
                    ..Default::default()
                }))
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = compare_with_latest_version(
            &handler,
            &ModuleResp {
                version: "1.1.0".to_string(),
                track: "stable".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            &err.to_string(),
            "stack @1.1.0 already exists with an equal or higher version(1.1.0) in track stable"
        );
    }

    #[test]
    async fn error_smaller_version() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_latest_stack_version()
            .returning(|_m: &str, _t: &str| {
                Ok(Some(ModuleResp {
                    version: "1.1.1".to_string(),
                    ..Default::default()
                }))
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = compare_with_latest_version(
            &handler,
            &ModuleResp {
                version: "1.1.0".to_string(),
                track: "stable".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            &err.to_string(),
            "stack @1.1.0 already exists with an equal or higher version(1.1.1) in track stable"
        );
    }

    #[test]
    async fn error_smaller_version_same_major_version() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_latest_stack_version()
            .returning(|_m: &str, _t: &str| {
                Ok(Some(ModuleResp {
                    version: "5.1.1".to_string(),
                    ..Default::default()
                }))
            });
        mock.expect_get_all_stack_versions()
            .once()
            .returning(|_m: &str, _t: &str| {
                Ok(vec![
                    ModuleResp {
                        version: "1.2.1".to_string(),
                        track_version: "stable#001.002.001".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "1.2.0".to_string(),
                        track_version: "stable#001.002.000".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "10.0.1".to_string(),
                        track_version: "stable#010.000.001".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "0.1.2".to_string(),
                        track_version: "stable#000.001.002".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "1.2.3".to_string(),
                        track_version: "stable#001.002.003".to_string(),
                        ..Default::default()
                    },
                ])
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = compare_with_latest_version(
            &handler,
            &ModuleResp {
                module: "my_module".to_string(),
                version: "1.1.0".to_string(),
                track: "stable".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            &err.to_string(),
            "stack my_module already exists with a higher version(1.2.3, same major) in track stable"
        );
    }

    #[test]
    async fn none_and_latest_when_no_versions() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_latest_stack_version()
            .returning(|_m: &str, _t: &str| Ok(None));

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = compare_with_latest_version(
            &handler,
            &ModuleResp {
                version: "1.1.0".to_string(),
                track: "stable".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_ok());
        let (diff, latest) = result.unwrap();
        assert!(
            diff.is_none(),
            "If there is no latest, the response should be none"
        );
        assert!(
            latest,
            "Since there is no latest, this will become the latest"
        );
    }
}

mod test_get_latest_version_before_next_major {
    use anyhow::anyhow;
    use env_defs::ModuleResp;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;
    use tokio::test;

    use crate::{
        interface::{GenericCloudHandler, TestCloudProvider},
        logic::api_stack::get_latest_version_before_next_major,
    };

    #[test]
    async fn latest_version_in_previous_major() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_all_stack_versions()
            .returning(|_m: &str, _t: &str| {
                Ok(vec![
                    ModuleResp {
                        version: "1.2.1".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#001.002.001".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "1.2.3".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#001.002.003".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "1.2.0".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#001.002.000".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "10.0.1".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#010.000.001".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "0.1.2".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#000.001.002".to_string(),
                        ..Default::default()
                    },
                ])
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = get_latest_version_before_next_major(
            &handler,
            &ModuleResp {
                version: "2.3.4".to_string(),
                track: "stable".to_string(),
                track_version: "stable#002.003.004".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_ok());
        assert_eq!(
            result.unwrap().unwrap().track_version,
            "stable#001.002.003".to_string(),
            "Should be a version from the previous major"
        );
    }

    #[test]
    async fn none_when_no_previous_version() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_all_stack_versions()
            .returning(|_m: &str, _t: &str| {
                Ok(vec![ModuleResp {
                    version: "10.0.1".to_string(),
                    track: "stable".to_string(),
                    track_version: "stable#010.000.001".to_string(),
                    ..Default::default()
                }])
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = get_latest_version_before_next_major(
            &handler,
            &ModuleResp {
                version: "2.3.4".to_string(),
                track: "stable".to_string(),
                track_version: "stable#002.003.004".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_ok());
        assert!(
            result.unwrap().is_none(),
            "Should be none, no earlier with same major, or earlier major"
        );
    }

    #[test]
    async fn version_is_higher_with_same_major() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_all_stack_versions()
            .returning(|_m: &str, _t: &str| {
                Ok(vec![
                    ModuleResp {
                        version: "2.0.0".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#002.000.000".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "10.0.1".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#010.000.001".to_string(),
                        ..Default::default()
                    },
                    ModuleResp {
                        version: "2.5.0".to_string(),
                        track: "stable".to_string(),
                        track_version: "stable#002.005.000".to_string(),
                        ..Default::default()
                    },
                ])
            });

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = get_latest_version_before_next_major(
            &handler,
            &ModuleResp {
                version: "2.3.4".to_string(),
                track: "stable".to_string(),
                track_version: "stable#002.003.004".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_ok());
        assert_eq!(
            result.unwrap().unwrap().track_version,
            "stable#002.005.000".to_string(),
            "Should be a version from same major but higher than input"
        );
    }

    #[test]
    async fn error_get_all_stack_versions() {
        let mut mock = TestCloudProvider::new();
        mock.expect_get_all_stack_versions()
            .once()
            .returning(|_m: &str, _t: &str| Err(anyhow!("ERROR-ALL-VERSIONS")));

        let handler = GenericCloudHandler::with_provider(Arc::new(mock), None);
        let result = get_latest_version_before_next_major(
            &handler,
            &ModuleResp {
                module: "my_module".to_string(),
                version: "2.3.4".to_string(),
                track: "stable".to_string(),
                track_version: "stable#002.003.004".to_string(),
                ..Default::default()
            },
        )
        .await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(
            err.to_string(),
            "unable to get versions for my_module in track stable: ERROR-ALL-VERSIONS".to_string(),
        );
    }
}
