mod initiator {
    use crate::Initiator;
    use pretty_assertions::assert_eq;
    use serde_json;

    #[test]
    fn serialize_as_string() {
        let cases = vec![
            (Initiator::User("kalle".to_string()), r#""User | kalle""#),
            (
                Initiator::Reconciler("InfraWeave".to_string()),
                r#""Reconciler | InfraWeave""#,
            ),
            (
                Initiator::Reconciler("kalle".to_string()),
                r#""Reconciler | kalle""#,
            ),
        ];

        let (actual, expected): (Vec<String>, Vec<String>) = cases
            .into_iter()
            .map(|(i, e)| (serde_json::to_string(&i).unwrap_or_default(), e.to_string()))
            .unzip();

        assert_eq!(actual, expected)
    }

    #[test]
    fn deserialize_from_string() {
        let cases = vec![
            (r#""User | kalle""#, Initiator::User("kalle".to_string())),
            (
                r#""Reconciler | InfraWeave""#,
                Initiator::Reconciler("InfraWeave".to_string()),
            ),
            (
                r#""Reconciler | kalle""#,
                Initiator::Reconciler("kalle".to_string()),
            ),
            (r#""anders""#, Initiator::User("anders".to_string())),
        ];

        let mut actual = Vec::with_capacity(cases.len());
        let mut expected = Vec::with_capacity(cases.len());

        cases.iter().for_each(|(s, i)| {
            actual.push(serde_json::from_str::<Initiator>(&s).unwrap());
            expected.push(i.clone());
        });

        assert_eq!(actual, expected)
    }

    #[test]
    fn deserialize_marker_only_as_prefix() {
        let cases = [
            (
                r#""ci-bot User | kalle""#,
                Initiator::User("ci-bot User | kalle".to_string()),
            ),
            (
                r#""legacy Reconciler | InfraWeave""#,
                Initiator::User("legacy Reconciler | InfraWeave".to_string()),
            ),
        ];

        let (actual, expected): (Vec<Initiator>, Vec<Initiator>) = cases
            .into_iter()
            .map(|(s, i)| (serde_json::from_str::<Initiator>(s).unwrap(), i))
            .unzip();

        assert_eq!(actual, expected)
    }
}
