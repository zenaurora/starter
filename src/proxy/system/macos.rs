//! Read snapshots via SystemConfiguration. Most administrator accounts can
//! write proxy settings with Apple's networksetup without an authorization
//! dialog. Retain the locked API for configurations the CLI cannot represent.
mod networksetup;

use super::State;
use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{
    CFData, CFDictionary, CFPropertyListCreateData, CFPropertyListCreateWithData,
    CFPropertyListFormat, CFRetained, CFString,
};
use objc2_security::{
    AuthorizationCreate, AuthorizationFlags, AuthorizationFree, AuthorizationRef,
};
use objc2_system_configuration::{
    SCNetworkProtocol, SCNetworkService, SCNetworkSet, SCPreferences,
};
use plist::Dictionary;
use std::{io::Cursor, ptr};

pub(super) fn change(
    ids: Option<&State>,
    edit: impl FnOnce(&mut State) -> Result<()>,
) -> Result<()> {
    if let Some(services) = networksetup::Services::current(ids)? {
        return services.change(edit);
    }
    Authorization::new()?.change(ids, edit)
}

struct Authorization(AuthorizationRef);

impl Drop for Authorization {
    fn drop(&mut self) {
        // SAFETY: the reference is created once in new and never copied out.
        unsafe {
            AuthorizationFree(self.0, AuthorizationFlags::Defaults);
        }
    }
}

impl Authorization {
    fn new() -> Result<Self> {
        let mut auth = ptr::null();
        // SAFETY: no rights or environment are supplied. macOS authorizes
        // the preferences operation itself, without running Starter as root.
        let status = unsafe {
            AuthorizationCreate(
                ptr::null(),
                ptr::null(),
                AuthorizationFlags::Defaults,
                &mut auth,
            )
        };
        ensure!(
            status == 0 && !auth.is_null(),
            "无法申请 macOS 网络设置权限"
        );
        Ok(Self(auth))
    }

    /// When recovering, visit the saved service IDs even after switching
    /// network locations. Do not touch unrelated or newly created services.
    fn change(
        &self,
        ids: Option<&State>,
        edit: impl FnOnce(&mut State) -> Result<()>,
    ) -> Result<()> {
        let name = CFString::from_str("Starter");
        // SAFETY: self owns the valid authorization until the preferences
        // session, and all network objects derived from it, have been released.
        let prefs = unsafe { SCPreferences::with_authorization(None, &name, None, self.0) }
            .context("无法打开系统网络设置")?;
        ensure!(
            prefs.lock(false),
            "网络设置正被占用或授权被拒绝，请稍后重试"
        );
        let _lock = Lock(&prefs);
        let services = match ids {
            Some(saved) => saved
                .keys()
                .filter_map(|id| SCNetworkService::copy(&prefs, &CFString::from_str(id)))
                .collect(),
            None => eligible(&prefs)?,
        };
        let mut state = State::new();
        let mut protocols = Vec::new();
        for service in services {
            let id = service
                .service_id()
                .context("无法读取网络服务编号")?
                .to_string();
            let Some(protocol) = proxy_protocol(&service) else {
                continue;
            };
            if ids.is_none() && !protocol.enabled() {
                continue;
            }
            let values = read(&protocol)?;
            state.insert(id.clone(), values.clone());
            protocols.push((id, protocol, values));
        }
        edit(&mut state)?;
        let mut changed = false;
        for (id, protocol, before) in protocols {
            let Some(after) = state.get(&id) else {
                continue;
            };
            if &before != after {
                let config = encode(after)?;
                // SAFETY: encode produced a property-list dictionary with
                // CFString keys. set_configuration copies it synchronously.
                ensure!(
                    unsafe { protocol.set_configuration(Some(&config)) },
                    "无法设置网络代理"
                );
                changed = true;
            }
        }
        if changed {
            ensure!(
                prefs.commit_changes(),
                "保存系统代理失败，请检查网络设置权限"
            );
        }
        // A previous restoration may have committed to disk just before
        // apply failed. Re-apply on retry even when the values already match.
        if changed || ids.is_some() {
            ensure!(prefs.apply_changes(), "系统代理未能生效");
        }
        Ok(())
    }
}

struct Lock<'a>(&'a SCPreferences);
impl Drop for Lock<'_> {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

fn eligible(prefs: &SCPreferences) -> Result<Vec<CFRetained<SCNetworkService>>> {
    let services = SCNetworkSet::current(prefs)
        .and_then(|set| set.services())
        .context("无法读取当前网络位置")?;
    // SAFETY: SCNetworkSetCopyServices documents an array of SCNetworkService.
    let typed = unsafe { services.cast_unchecked::<SCNetworkService>() };
    Ok(typed
        .iter()
        .filter(|service| {
            service.enabled()
                && service
                    .interface()
                    .and_then(|net| net.interface_type())
                    .is_some_and(|kind| {
                        matches!(kind.to_string().as_str(), "IEEE80211" | "Ethernet")
                    })
        })
        .collect())
}

fn proxy_protocol(service: &SCNetworkService) -> Option<CFRetained<SCNetworkProtocol>> {
    service.protocol(&CFString::from_str("Proxies"))
}

fn read(protocol: &SCNetworkProtocol) -> Result<Dictionary> {
    let Some(config) = protocol.configuration() else {
        return Ok(Dictionary::new());
    };
    // SAFETY: SCNetworkProtocolGetConfiguration returns a property list.
    // The null error pointer declines the optional CFError output.
    let data = unsafe {
        CFPropertyListCreateData(
            None,
            Some(config.as_ref()),
            CFPropertyListFormat::BinaryFormat_v1_0,
            0,
            ptr::null_mut(),
        )
    }
    .context("无法读取系统代理设置")?;
    Ok(plist::from_reader(Cursor::new(data.to_vec()))?)
}

fn encode(values: &Dictionary) -> Result<CFRetained<CFDictionary>> {
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, values)?;
    let data = CFData::from_bytes(&bytes);
    // SAFETY: data outlives the call and both optional out-parameters are null.
    let value = unsafe {
        CFPropertyListCreateWithData(None, Some(&data), 0, ptr::null_mut(), ptr::null_mut())
    }
    .context("无法转换代理设置")?;
    value
        .downcast::<CFDictionary>()
        .map_err(|_| anyhow::anyhow!("代理配置应为字典"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only native smoke test. No authorization, lock, write or apply.
    #[test]
    #[ignore = "requires a configured macOS network location"]
    fn can_read_current_network_services() -> Result<()> {
        let prefs = SCPreferences::new(None, &CFString::from_str("Starter test"), None)
            .context("preferences")?;
        let services = eligible(&prefs)?;
        let mut count = 0;
        for service in services {
            if let Some(protocol) = proxy_protocol(&service) {
                encode(&read(&protocol)?)?;
                count += 1;
            }
        }
        ensure!(count > 0, "未找到 Wi-Fi 或以太网服务");
        Ok(())
    }
}
