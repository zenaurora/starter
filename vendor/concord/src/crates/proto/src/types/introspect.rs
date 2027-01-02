use serde_json::Value;

dto! {
    pub struct RuleInspectParams {
        pub lines: Vec<String>,
        #[serde(default)]
        pub classical: bool,
    }

    pub struct InspectedRule {
        pub valid: bool,
        pub kind: String,
        pub payload: String,
        pub target: String,
        pub canonical_condition: String,
        pub params: Vec<String>,
        pub no_resolve: bool,
        pub src: bool,
        pub extended: bool,
        pub subscription_safe: bool,
        pub geosite_codes: Vec<String>,
        pub geoip_codes: Vec<String>,
        pub rule_sets: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }

    pub struct RuleInspectResult {
        pub items: Vec<InspectedRule>,
    }

    pub struct ProtocolSpecView {
        pub kind: String,
        pub label: String,
        pub tier: String,
        pub editable_in_form: bool,
        pub requires_server: bool,
        pub supports_tls: bool,
        pub optional_tls: bool,
        pub supports_ws: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub user_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub secret_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub sni_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub cipher_key: Option<String>,
        pub defaults: Value,
    }

    pub struct ProtocolCatalog {
        pub protocols: Vec<ProtocolSpecView>,
    }

    pub struct GeoSitesParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub path: Option<String>,
    }

    pub struct GeoSiteList {
        pub codes: Vec<String>,
    }
}
