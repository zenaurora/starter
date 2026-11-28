use super::Power;
use anyhow::{Result, ensure};

pub fn power(action: Power) -> Result<()> {
    use anyhow::Context;
    use objc2_foundation::{NSAppleEventDescriptor, NSData};
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn AESendMessage(
            event: *const std::ffi::c_void,
            reply: *mut std::ffi::c_void,
            mode: i32,
            timeout: std::ffi::c_long,
        ) -> i32;
    }
    objc2::rc::autoreleasepool(|_| {
        if action == Power::Lock {
            // No Accessibility permission or synthesized keyboard events. This
            // private login entry point is resolved at runtime, never assumed.
            unsafe {
                let library = libc::dlopen(
                    c"/System/Library/PrivateFrameworks/login.framework/login".as_ptr(),
                    libc::RTLD_LAZY,
                );
                ensure!(
                    !library.is_null(),
                    "此 macOS 版本不支持直接锁屏，请使用 Control+Command+Q"
                );
                // The private symbol can change between macOS releases; resolve
                // it at runtime and keep the keyboard shortcut as a fallback.
                let pointer = libc::dlsym(library, c"SACLockScreenImmediate".as_ptr());
                if pointer.is_null() {
                    libc::dlclose(library);
                    anyhow::bail!("锁屏接口不可用，请使用 Control+Command+Q");
                }
                let lock: unsafe extern "C" fn() = std::mem::transmute(pointer);
                lock();
                libc::dlclose(library);
            }
            return Ok(());
        }
        // Loginwindow's system-process Apple events ask apps to save before
        // restart/shutdown. They do not force-kill applications or need sudo.
        let psn = [0u32, 1u32];
        let data = NSData::with_bytes(unsafe {
            std::slice::from_raw_parts(psn.as_ptr().cast(), std::mem::size_of_val(&psn))
        });
        let target = NSAppleEventDescriptor::descriptorWithDescriptorType_data(
            u32::from_be_bytes(*b"psn "),
            Some(&data),
        )
        .context("系统会话不可用")?;
        let event_id = match action {
            Power::Sleep => *b"slep",
            Power::Restart => *b"rest",
            Power::Shutdown => *b"shut",
            Power::Lock => unreachable!(),
        };
        let event = NSAppleEventDescriptor::appleEventWithEventClass_eventID_targetDescriptor_returnID_transactionID(
            u32::from_be_bytes(*b"aevt"), u32::from_be_bytes(event_id), Some(&target), -1, 0);
        // A no-reply send deliberately has no descriptor to return. Use its
        // OSStatus rather than interpreting Foundation's nil reply as failure.
        let status =
            unsafe { AESendMessage(event.aeDesc().cast(), std::ptr::null_mut(), 1 | 32, 600) };
        ensure!(status == 0, "系统操作未成功发送（macOS 错误 {status}）");
        Ok(())
    })
}

pub fn open_settings(url: &str) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()?;
    ensure!(status.success(), "无法打开系统设置，请从系统菜单打开");
    Ok(())
}
