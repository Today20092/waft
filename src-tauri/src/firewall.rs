//! The shell's firewall commands: whether Windows Firewall keeps other devices
//! from reaching Waft, and the two ways to change that. Other platforms have no
//! check.

use crate::Result;

#[cfg(not(windows))]
fn windows_only<T>() -> Result<T> {
    Err(waft_core::CoreError::Unimplemented {
        feature: "changing the firewall".into(),
    })
}

/// Runs blocking Windows calls off the async threads.
#[cfg(windows)]
async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> windows::core::Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(run)
        .await
        .map_err(crate::shell_error)?
        .map_err(crate::shell_error)
}

/// Whether this device's firewall keeps others from connecting to Waft.
#[tauri::command]
#[specta::specta]
pub async fn firewall_blocks_waft() -> Result<bool> {
    #[cfg(windows)]
    return blocking(|| defender::blocks(&std::env::current_exe()?)).await;
    #[cfg(not(windows))]
    Ok(false)
}

/// Asks Windows (a UAC prompt) to let other devices connect to Waft.
#[tauri::command]
#[specta::specta]
pub async fn allow_through_firewall() -> Result<()> {
    #[cfg(windows)]
    return blocking(defender::ask_to_allow).await;
    #[cfg(not(windows))]
    windows_only()
}

/// Opens Windows' "Allow an app through the firewall" page.
#[tauri::command]
#[specta::specta]
pub fn open_firewall_settings() -> Result<()> {
    #[cfg(windows)]
    return std::process::Command::new("control.exe")
        .args([
            "/name",
            "Microsoft.WindowsFirewall",
            "/page",
            "pageConfigureApps",
        ])
        .spawn()
        .map(drop)
        .map_err(crate::shell_error);
    #[cfg(not(windows))]
    windows_only()
}

#[cfg(windows)]
pub use defender::exit_if_helper;

#[cfg(windows)]
mod defender {
    use std::path::Path;

    use windows::Win32::Foundation::{CloseHandle, E_FAIL, VARIANT_TRUE, WAIT_OBJECT_0};
    use windows::Win32::NetworkManagement::WindowsFirewall::{
        INetFwPolicy2, INetFwRule, NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK,
        NET_FW_IP_PROTOCOL_ANY, NET_FW_IP_PROTOCOL_TCP, NET_FW_IP_PROTOCOL_UDP,
        NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC,
        NET_FW_RULE_DIR_IN, NetFwPolicy2, NetFwRule,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch,
    };
    use windows::Win32::System::Ole::IEnumVARIANT;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{BSTR, Error, HSTRING, Interface, PCWSTR, Result, w};

    /// Makes an elevated copy of Waft add its firewall rule and exit.
    const ALLOW_ARG: &str = "--allow-firewall";

    /// An active network profile with the firewall on.
    struct Profile {
        bit: i32,
        block_all: bool,
        default_block: bool,
    }

    /// An enabled inbound UDP or TCP rule naming this program.
    #[derive(Clone, Copy)]
    struct Rule {
        block: bool,
        profiles: i32,
    }

    /// Windows' order: a block rule beats any allow rule, and with neither the
    /// profile's default applies. Blocked on any active network counts, since
    /// the other device may be on that one.
    fn is_blocked(profiles: &[Profile], rules: &[Rule]) -> bool {
        profiles.iter().any(|profile| {
            let has = |block| {
                rules
                    .iter()
                    .any(|r| r.block == block && r.profiles & profile.bit != 0)
            };
            profile.block_all || has(true) || (profile.default_block && !has(false))
        })
    }

    fn with_policy<T>(run: impl FnOnce(&INetFwPolicy2) -> Result<T>) -> Result<T> {
        // SAFETY: COM is initialised on this thread for as long as the policy
        // and everything read from it live, and uninitialised exactly once.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let result = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
                .and_then(|policy| run(&policy));
            CoUninitialize();
            result
        }
    }

    // shortcut: only rules that name this program's path count, not port-wide
    // rules or paths written with %variables%; widen if reports show those.
    fn rules_for(policy: &INetFwPolicy2, program: &Path) -> Result<Vec<INetFwRule>> {
        let program = program.to_string_lossy().to_lowercase();
        let mut found = Vec::new();
        // SAFETY: plain COM getters on live interfaces.
        unsafe {
            let all: IEnumVARIANT = policy.Rules()?._NewEnum()?.cast()?;
            loop {
                let mut item = [VARIANT::default()];
                let mut fetched = 0;
                all.Next(&mut item, &mut fetched).ok()?;
                if fetched == 0 {
                    return Ok(found);
                }
                let rule: INetFwRule = IDispatch::try_from(&item[0])?.cast()?;
                if rule.ApplicationName()?.to_string().to_lowercase() == program
                    && rule.Direction()? == NET_FW_RULE_DIR_IN
                    && rule.Enabled()?.as_bool()
                    && [
                        NET_FW_IP_PROTOCOL_UDP.0,
                        NET_FW_IP_PROTOCOL_TCP.0,
                        NET_FW_IP_PROTOCOL_ANY.0,
                    ]
                    .contains(&rule.Protocol()?)
                {
                    found.push(rule);
                }
            }
        }
    }

    /// Whether the firewall keeps other devices from reaching `program` over
    /// UDP (iroh) or TCP (LocalSend). Reading rules needs no extra rights.
    pub(super) fn blocks(program: &Path) -> Result<bool> {
        with_policy(|policy| {
            let mut profiles = Vec::new();
            // SAFETY: plain COM getters on a live interface.
            unsafe {
                let active = policy.CurrentProfileTypes()?;
                for kind in [
                    NET_FW_PROFILE2_DOMAIN,
                    NET_FW_PROFILE2_PRIVATE,
                    NET_FW_PROFILE2_PUBLIC,
                ] {
                    if active & kind.0 != 0 && policy.get_FirewallEnabled(kind)?.as_bool() {
                        profiles.push(Profile {
                            bit: kind.0,
                            block_all: policy.get_BlockAllInboundTraffic(kind)?.as_bool(),
                            default_block: policy.get_DefaultInboundAction(kind)?
                                == NET_FW_ACTION_BLOCK,
                        });
                    }
                }
            }
            let rules = rules_for(policy, program)?
                .iter()
                // SAFETY: as above.
                .map(|rule| unsafe {
                    let read = Rule {
                        block: rule.Action()? == NET_FW_ACTION_BLOCK,
                        profiles: rule.Profiles()?,
                    };
                    Ok((rule.Protocol()?, read))
                })
                .collect::<Result<Vec<_>>>()?;
            // Blocked if either protocol is: a UDP-only allow rule leaves TCP shut.
            Ok([NET_FW_IP_PROTOCOL_UDP.0, NET_FW_IP_PROTOCOL_TCP.0]
                .into_iter()
                .any(|protocol| {
                    let rules: Vec<Rule> = rules
                        .iter()
                        .filter(|(p, _)| *p == protocol || *p == NET_FW_IP_PROTOCOL_ANY.0)
                        .map(|(_, r)| *r)
                        .collect();
                    is_blocked(&profiles, &rules)
                }))
        })
    }

    /// The only networks the Fix opens: never Public, which is the café and
    /// airport profile.
    const OPENED: i32 = NET_FW_PROFILE2_PRIVATE.0 | NET_FW_PROFILE2_DOMAIN.0;

    /// A block rule's profiles once the Fix has left Private and Domain out of
    /// it; zero means nothing is left to block, so the rule can go off.
    fn keep_blocking(profiles: i32) -> i32 {
        profiles & NET_FW_PROFILE2_PUBLIC.0 & !OPENED
    }

    /// Allows inbound UDP and TCP from the local subnet to `program` on Private and
    /// Domain networks. Needs administrator rights.
    fn allow(program: &Path) -> Result<()> {
        with_policy(|policy| {
            let rules = rules_for(policy, program)?;
            // SAFETY: plain COM calls on live interfaces.
            unsafe {
                // Dismissing Windows' own prompt leaves block rules, which beat
                // any allow rule. Only this program's rules are touched, and only
                // on the networks being opened: a rule that also covers Public
                // keeps blocking there. Disabled rather than removed: removal is
                // by name, and names aren't unique.
                for rule in rules {
                    if rule.Action()? != NET_FW_ACTION_BLOCK || rule.Profiles()? & OPENED == 0 {
                        continue;
                    }
                    match keep_blocking(rule.Profiles()?) {
                        0 => rule.SetEnabled(Default::default())?,
                        left => rule.SetProfiles(left)?,
                    }
                }
                let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
                rule.SetName(&BSTR::from("Waft"))?;
                rule.SetDescription(&BSTR::from(
                    "Lets devices on your private network send to Waft.",
                ))?;
                rule.SetApplicationName(&BSTR::from(program.to_string_lossy().as_ref()))?;
                rule.SetProtocol(NET_FW_IP_PROTOCOL_ANY.0)?;
                rule.SetDirection(NET_FW_RULE_DIR_IN)?;
                rule.SetAction(NET_FW_ACTION_ALLOW)?;
                rule.SetProfiles(OPENED)?;
                rule.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
                rule.SetEnabled(VARIANT_TRUE)?;
                policy.Rules()?.Add(&rule)
            }
        })
    }

    /// If this process is the elevated helper, adds the rule and exits before
    /// any of the app starts. It only ever allows its own program.
    // The elevated helper is never an update's relaunch: `ask_to_allow` starts it.
    #[allow(clippy::disallowed_methods)]
    pub fn exit_if_helper() {
        if std::env::args_os().nth(1).is_some_and(|a| a == ALLOW_ARG) {
            let done = std::env::current_exe()
                .map_err(Error::from)
                .and_then(|program| allow(&program));
            std::process::exit(i32::from(done.is_err()));
        }
    }

    /// Runs this program again as administrator (the UAC prompt) to add the
    /// rule, and waits for it. Fails if the user says no.
    pub(super) fn ask_to_allow() -> Result<()> {
        let program = HSTRING::from(std::env::current_exe()?.as_os_str());
        let parameters = HSTRING::from(ALLOW_ARG);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(program.as_ptr()),
            lpParameters: PCWSTR(parameters.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: the strings outlive the call, and the process handle it
        // returns is closed once.
        unsafe {
            // The shell may use COM to start a program.
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
            let started = ShellExecuteExW(&mut info);
            CoUninitialize();
            started?;
            let waited = WaitForSingleObject(info.hProcess, 60_000);
            let mut code = 1;
            let read = GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess)?;
            read?;
            if waited != WAIT_OBJECT_0 || code != 0 {
                return Err(Error::new(E_FAIL, "Windows didn't add the firewall rule"));
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const PRIVATE: i32 = NET_FW_PROFILE2_PRIVATE.0;
        const PUBLIC: i32 = NET_FW_PROFILE2_PUBLIC.0;

        fn on(bit: i32) -> Profile {
            Profile {
                bit,
                block_all: false,
                default_block: true,
            }
        }

        fn allow_on(profiles: i32) -> Rule {
            Rule {
                block: false,
                profiles,
            }
        }

        fn block_on(profiles: i32) -> Rule {
            Rule {
                block: true,
                profiles,
            }
        }

        #[test]
        fn blocked_until_a_rule_allows_the_active_network() {
            assert!(is_blocked(&[on(PRIVATE)], &[]));
            assert!(is_blocked(&[on(PRIVATE)], &[allow_on(PUBLIC)]));
            assert!(!is_blocked(&[on(PRIVATE)], &[allow_on(PRIVATE | PUBLIC)]));
        }

        #[test]
        fn a_block_rule_beats_an_allow_rule() {
            let rules = [allow_on(PRIVATE), block_on(PRIVATE)];
            assert!(is_blocked(&[on(PRIVATE)], &rules));
            // A block rule for a network not in use changes nothing.
            let rules = [allow_on(PRIVATE), block_on(PUBLIC)];
            assert!(!is_blocked(&[on(PRIVATE)], &rules));
            // Unless that network is in use too.
            assert!(is_blocked(&[on(PRIVATE), on(PUBLIC)], &rules));
        }

        #[test]
        fn the_fix_never_opens_or_unblocks_public() {
            assert_eq!(OPENED & PUBLIC, 0);
            // A block rule meant for Private alone goes off.
            assert_eq!(keep_blocking(PRIVATE), 0);
            // One that also covers Public keeps blocking there.
            assert_eq!(keep_blocking(PRIVATE | PUBLIC), PUBLIC);
            assert_eq!(keep_blocking(PUBLIC), PUBLIC);
            // "All networks" is a bit mask too.
            assert_eq!(keep_blocking(i32::MAX), PUBLIC);
        }

        #[test]
        fn follows_the_profile_settings() {
            // The firewall is off on every network in use.
            assert!(!is_blocked(&[], &[block_on(PRIVATE)]));
            let open = Profile {
                default_block: false,
                ..on(PRIVATE)
            };
            assert!(!is_blocked(&[open], &[]));
            let shut = Profile {
                block_all: true,
                ..on(PRIVATE)
            };
            assert!(is_blocked(&[shut], &[allow_on(PRIVATE)]));
        }
    }
}
