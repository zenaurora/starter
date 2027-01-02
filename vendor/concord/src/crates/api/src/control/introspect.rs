//! Stateless configuration and resource introspection endpoints used by hosts
//! (such as Starter) to share Concord's authoritative rule parser, protocol
//! field catalog, and GeoSite database reader without duplicating logic.

use std::path::PathBuf;

use concord_engine::ops::{self, inspect_rule_line, protocol_catalog};
use concord_proto::ApiError;
use concord_proto::types::*;

use super::{Control, data_error};

const MAX_INSPECT_LINES: usize = 8192;
const MAX_LINE_BYTES: usize = 2048;

impl Control {
    pub(super) async fn rule_inspect(
        &self,
        params: RuleInspectParams,
    ) -> Result<RuleInspectResult, ApiError> {
        if params.lines.len() > MAX_INSPECT_LINES {
            return Err(ApiError::invalid_field("lines", "too many rule lines"));
        }
        let classical = params.classical;
        let mut items = Vec::with_capacity(params.lines.len());
        for line in params.lines {
            if line.len() > MAX_LINE_BYTES || line.chars().any(char::is_control) {
                items.push(invalid_rule("invalid_format"));
                continue;
            }
            match inspect_rule_line(&line, classical) {
                Ok(info) => items.push(InspectedRule {
                    valid: true,
                    kind: info.kind,
                    payload: info.payload,
                    target: info.target,
                    canonical_condition: info.canonical_condition,
                    params: info.params,
                    no_resolve: info.no_resolve,
                    src: info.src,
                    extended: info.extended,
                    subscription_safe: info.subscription_safe,
                    geosite_codes: info.geosite_codes,
                    geoip_codes: info.geoip_codes,
                    rule_sets: info.rule_sets,
                    error: None,
                }),
                Err(_) => items.push(invalid_rule("invalid_rule")),
            }
        }
        Ok(RuleInspectResult { items })
    }

    pub(super) async fn config_protocol_catalog(
        &self,
        _: Empty,
    ) -> Result<ProtocolCatalog, ApiError> {
        let protocols = protocol_catalog()
            .into_iter()
            .map(|spec| ProtocolSpecView {
                kind: spec.kind.to_string(),
                label: spec.label.to_string(),
                tier: spec.tier.to_string(),
                editable_in_form: spec.editable_in_form,
                requires_server: spec.requires_server,
                supports_tls: spec.supports_tls,
                optional_tls: spec.optional_tls,
                supports_ws: spec.supports_ws,
                user_key: spec.user_key.map(String::from),
                secret_key: spec.secret_key.map(String::from),
                sni_key: spec.sni_key.map(String::from),
                cipher_key: spec.cipher_key.map(String::from),
                defaults: spec.defaults,
            })
            .collect();
        Ok(ProtocolCatalog { protocols })
    }

    pub(super) async fn geo_sites(&self, params: GeoSitesParams) -> Result<GeoSiteList, ApiError> {
        let codes = match params.path {
            Some(path) => {
                let p = PathBuf::from(&path);
                if !p.is_absolute() {
                    return Err(ApiError::invalid_field("path", "path must be absolute"));
                }
                ops::list_geosite_codes_async(p).await.map_err(data_error)?
            }
            None => {
                self.require_initialized()?;
                let home = self
                    .engine
                    .home()
                    .ok_or_else(|| ApiError::invalid_field("path", "core home not initialized"))?;
                ops::list_geosite_codes_async(home.join("GeoSite.dat"))
                    .await
                    .map_err(data_error)?
            }
        };
        Ok(GeoSiteList { codes })
    }
}

fn invalid_rule(code: &str) -> InspectedRule {
    InspectedRule {
        valid: false,
        kind: String::new(),
        payload: String::new(),
        target: String::new(),
        canonical_condition: String::new(),
        params: Vec::new(),
        no_resolve: false,
        src: false,
        extended: false,
        subscription_safe: false,
        geosite_codes: Vec::new(),
        geoip_codes: Vec::new(),
        rule_sets: Vec::new(),
        error: Some(code.to_string()),
    }
}
