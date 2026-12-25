//! Runnable check for the `--serve` mDNS announcement: publish the service,
//! browse for it from a second daemon, check the TXT records, then withdraw.

use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use weather_tui::mdns_announce::{self, SERVICE_TYPE};

#[test]
fn announcement_is_published_and_withdrawn() {
    let port = 18766;
    let ann = mdns_announce::publish(port).expect("publish mDNS service");
    assert!(ann.fullname().contains("Weather TUI"));
    assert!(ann.fullname().contains("_weather-tui._tcp"));

    let browser = ServiceDaemon::new().expect("browse daemon");
    let rx = browser.browse(SERVICE_TYPE).expect("browse _weather-tui._tcp");

    let mut found = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left.min(Duration::from_millis(500))) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let name = info.get_fullname().to_string();
                if name.contains("Weather TUI") || name.contains("weather-tui") {
                    found = Some(info);
                    break;
                }
            }
            _ => {}
        }
    }
    let info = found.expect("mDNS announcement not seen by browser");
    assert_eq!(info.get_port(), port, "SRV port");
    let props = info.get_properties();
    assert_eq!(props.get_property_val_str("version"), Some("1"), "TXT version=1");
    assert_eq!(
        props.get_property_val_str("port"),
        Some(port.to_string().as_str()),
        "TXT port"
    );
    assert!(!info.get_addresses().is_empty(), "at least one address announced");

    let _ = browser.shutdown();
    // Withdraw cleanly: no panic, daemon stops.
    ann.withdraw();
}
