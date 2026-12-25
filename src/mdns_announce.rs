//! mDNS announcement for `weather-tui --serve`.
//!
//! The bedside display finds the server on the local network without the
//! address typed in. While `--serve` runs, the app announces:
//!
//! * service type: `_weather-tui._tcp.local.`
//! * instance name: `Weather TUI`
//! * host name: `weather-tui.local.`
//! * TXT: `version=1` and `port=<port>`
//!
//! On exit the service is withdrawn cleanly (unregister + daemon shutdown).
//! Local network only; no keys or addresses are stored.

use std::collections::HashMap;

use mdns_sd::{ServiceDaemon, ServiceInfo};

pub const SERVICE_TYPE: &str = "_weather-tui._tcp.local.";
pub const INSTANCE_NAME: &str = "Weather TUI";
pub const HOST_NAME: &str = "weather-tui.local.";
pub const VERSION: &str = "1";

/// Handle for one running announcement. Drop or call `withdraw` on exit.
pub struct Announcement {
    daemon: Option<ServiceDaemon>,
    fullname: String,
}

impl Announcement {
    /// Remove the service from the network and stop the mDNS daemon.
    pub fn withdraw(mut self) {
        if let Some(d) = self.daemon.take() {
            let _ = d.unregister(&self.fullname);
            // Give the goodbye packet a moment to go out before shutdown.
            std::thread::sleep(std::time::Duration::from_millis(150));
            let _ = d.shutdown();
        }
    }

    /// Full service name, e.g. "Weather TUI._weather-tui._tcp.local.".
    pub fn fullname(&self) -> &str {
        &self.fullname
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        if let Some(d) = self.daemon.take() {
            let _ = d.unregister(&self.fullname);
            let _ = d.shutdown();
        }
    }
}

/// Publish the `_weather-tui._tcp` service on `port`, with all local IPv4
/// addresses announced automatically.
pub fn publish(port: u16) -> Result<Announcement, String> {
    let daemon = ServiceDaemon::new().map_err(|e| format!("mDNS start failed: {e}"))?;
    let mut props: HashMap<String, String> = HashMap::new();
    props.insert("version".to_string(), VERSION.to_string());
    props.insert("port".to_string(), port.to_string());
    let info = ServiceInfo::new(SERVICE_TYPE, INSTANCE_NAME, HOST_NAME, "", port, props)
        .map_err(|e| format!("mDNS service info failed: {e}"))?
        .enable_addr_auto();
    let fullname = info.get_fullname().to_string();
    daemon
        .register(info)
        .map_err(|e| format!("mDNS register failed: {e}"))?;
    Ok(Announcement { daemon: Some(daemon), fullname })
}
