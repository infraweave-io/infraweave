use crate::DriftDetection;

#[test]
fn drift_detection_defaults_from_json() {
    let source = r#"{}"#;
    let drift_detection_from_json = serde_json::from_str::<DriftDetection>(source).unwrap();
    assert_eq!(drift_detection_from_json, DriftDetection::default())
}

#[test]
fn drift_detection_defaults_from_yaml() {
    let source = r#"{}"#;
    let drift_detection_from_yaml = serde_yaml::from_str::<DriftDetection>(source).unwrap();
    assert_eq!(drift_detection_from_yaml, DriftDetection::default());
}
