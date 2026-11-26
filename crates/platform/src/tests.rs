use super::*;
use std::cell::Cell;

#[derive(Default)]
struct Fake {
    count: Cell<usize>,
    inspections: Cell<usize>,
}

impl Backend for Fake {
    fn connected(&self) -> Result<Vec<usize>, String> {
        Ok(vec![self.count.get()])
    }

    fn inspect(&self, _: BuiltinPlugin) -> Result<String, String> {
        self.inspections.set(self.inspections.get() + 1);
        Ok("端点清单".into())
    }
}

const ID: &str = "sony.inzone-h6-air";

#[test]
fn discovery_recommends_but_never_installs_or_starts_a_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let panel = Platform::new(temp.path().join("grants"), Fake::default());
    panel.backend.count.set(1);
    let rows = panel.refresh().unwrap().devices;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].plugin_id, ID);
    assert!(rows[0].connected && !rows[0].installed);
    assert!(panel.inspect(ID).is_err());
    assert_eq!(panel.backend.inspections.get(), 0);
    assert!(!panel.grants.exists());
}

#[test]
fn a_users_choice_persists_until_removed_even_after_unplugging() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("grants");
    let first = Platform::new(root.clone(), Fake::default());
    assert!(first.set_installed(ID, true).is_err(), "no device to offer");
    first.backend.count.set(2);
    first.set_installed(ID, true).unwrap();
    first.set_installed(ID, true).unwrap();
    assert_eq!(first.refresh().unwrap().devices.len(), 1);
    assert_eq!(first.inspect(ID).unwrap(), "端点清单");
    assert_eq!(first.backend.inspections.get(), 1);

    let next_launch = Platform::new(root, Fake::default());
    let offline = next_launch.refresh().unwrap().devices;
    assert!(offline[0].installed && !offline[0].connected);
    next_launch.set_installed(ID, false).unwrap();
    next_launch.set_installed(ID, false).unwrap();
    assert!(next_launch.refresh().unwrap().devices.is_empty());
    assert!(next_launch.inspect(ID).is_err());
}

#[test]
fn a_stale_or_invalid_grant_never_runs_the_plugin() {
    let root = tempfile::tempdir().unwrap();
    let panel = Platform::new(root.path().to_owned(), Fake::default());
    fs::File::create(root.path().join("sony.inzone-h6-air.v0.enabled")).unwrap();
    assert!(panel.inspect(ID).is_err());
    fs::write(root.path().join("sony.inzone-h6-air.v1.enabled"), b"broken").unwrap();
    assert!(panel.inspect(ID).is_err());
    assert_eq!(panel.backend.inspections.get(), 0);
    panel.set_installed(ID, false).unwrap();
    assert!(panel.refresh().unwrap().devices.is_empty());
}

#[test]
fn only_catalog_ids_can_be_installed_inspected_or_removed() {
    let root = tempfile::tempdir().unwrap();
    let panel = Platform::new(root.path().join("grants"), Fake::default());
    panel.backend.count.set(1);
    let unrelated = root.path().join("keep.txt");
    fs::write(&unrelated, b"keep").unwrap();
    for id in ["atk.mouse", "../keep.txt", "SONY.INZONE-H6-AIR"] {
        assert!(panel.set_installed(id, true).is_err());
        assert!(panel.inspect(id).is_err());
        assert!(panel.set_installed(id, false).is_err());
    }
    assert_eq!(fs::read(unrelated).unwrap(), b"keep");
    assert!(!panel.grants.exists());
}
