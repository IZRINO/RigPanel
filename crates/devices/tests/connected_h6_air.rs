#![cfg(windows)]

use rigpanel_devices::{UsbId, connected_usb, discover};

/// A manual fixture test: real H6 Air USB box and working endpoint registration.
/// Prints only the shared model and aggregate counts, never instance identifiers.
#[test]
#[ignore = "requires a physically connected Sony INZONE H6 Air USB audio box"]
fn connected_h6_air_has_bound_playback_and_capture_endpoints() {
    let id = UsbId {
        vid: 0x054c,
        pid: 0x0fc0,
    };
    let connected = connected_usb(&[id, id]).expect("Windows USB discovery failed");
    let devices = discover(&[id]).expect("Windows discovery failed");
    assert!(!devices.is_empty(), "H6 Air USB box was not detected");
    assert_eq!(connected, vec![id; devices.len()]);
    for device in devices {
        assert_eq!(device.id, id);
        let endpoints = device.endpoints.expect("endpoint inventory unavailable");
        println!(
            "H6 Air USB box: playback={}, capture={}",
            endpoints.playback, endpoints.capture
        );
        assert!(endpoints.playback > 0 && endpoints.capture > 0);
    }
}
