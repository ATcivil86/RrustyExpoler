use crate::statefile::WorkAreaRec;
use crate::tbctl::{Controller, MaskedEdge};
use crate::tbfakes::{FakeWorld, two_monitor_desktop};
use crate::tbmodel::MonitorGeom;

fn setup() -> (Controller, FakeWorld) {
    let mut world = FakeWorld::new(two_monitor_desktop());
    world.monitors = vec![
        MonitorGeom { id: "A".into(), rect: [0, 0, 2560, 1440], work: [0, 0, 2560, 1314], primary: true },
        MonitorGeom { id: "B".into(), rect: [-1440, -200, 0, 2359], work: [-1440, -200, 0, 2311], primary: false },
    ];
    (Controller::new(4242, 123).with_band(Some(78)), world)
}

#[test]
fn publishes_confirmed_edges_and_each_docks_requested_device_pixels() {
    let (mut ctl, mut world) = setup();
    ctl.set_other_bands(&mut world, vec![("B".into(), 60)]);
    ctl.set_wanted(&mut world, true);
    assert_eq!(world.masked_edges, [
        MaskedEdge { monitor: "A".into(), screen: [0, 0, 2560, 1440], taskbar_top: 1392, band_px: Some(78) },
        MaskedEdge { monitor: "B".into(), screen: [-1440, -200, 0, 2359], taskbar_top: 2311, band_px: Some(60) },
    ]);
    assert!(world.pos("wait_hidden").unwrap() < world.pos("edges:2").unwrap());
    ctl.tick(&mut world);
    ctl.work_area_changed(&mut world);
    assert_eq!(world.count("edges:"), 1);
    assert!(world.work_sets.is_empty() && world.state.original_work_areas().is_empty());
}

#[test]
fn unconfirmed_and_side_taskbars_do_not_share_their_edges() {
    let (mut ctl, mut world) = setup();
    world.hide_lost.push(0x1002);
    world.desktop.borrow_mut()[0].rect = [0, 0, 48, 1440];
    ctl.set_wanted(&mut world, true);
    assert!(world.masked_edges.is_empty());
    assert!(world.work_sets.is_empty());
}

#[test]
fn retains_a_floating_docks_edge_and_releases_it_after_restore() {
    let (mut ctl, mut world) = setup();
    ctl.set_wanted(&mut world, true);
    ctl.set_band(&mut world, None);
    assert_eq!(world.masked_edges[0].band_px, None);
    ctl.set_other_bands(&mut world, vec![("B".into(), 32)]);
    assert_eq!(world.masked_edges[1].band_px, Some(32));
    world.show_lost.push(0x1001);
    ctl.set_wanted(&mut world, false);
    assert!(ctl.restore_pending());
    world.show_lost.clear();
    world.now += 5000;
    ctl.tick(&mut world);
    assert!(world.masked_edges.is_empty() && world.work_sets.is_empty());
}

#[test]
fn topology_changes_drop_old_edges_and_keep_current_foreign_work_areas() {
    let (mut ctl, mut world) = setup();
    ctl.set_wanted(&mut world, true);
    world.monitors[0].work = [36, 20, 2560, 1274];
    world.monitors.truncate(1);
    ctl.displays_changed(&mut world);
    assert_eq!(world.masked_edges.len(), 1);
    ctl.quit(&mut world);
    assert_eq!(world.monitors[0].work, [36, 20, 2560, 1274]);
    assert!(world.masked_edges.is_empty() && world.work_sets.is_empty());
}

#[test]
fn discarded_originals_from_a_clean_old_session_are_never_replayed() {
    let (mut ctl, mut world) = setup();
    world.state.set_original_work_areas(&[WorkAreaRec { monitor: "A".into(), rect: [0, 0, 2560, 1392] }]);
    ctl.set_wanted(&mut world, true);
    ctl.quit(&mut world);
    assert!(world.work_sets.is_empty());
}

#[test]
fn pending_legacy_manual_reservations_still_recover() {
    let (mut ctl, mut world) = setup();
    ctl.set_wanted(&mut world, true);
    world.state.set_original_work_areas(&[WorkAreaRec { monitor: "A".into(), rect: [0, 0, 2560, 1392] }]);
    world.work_fails = true;
    ctl.quit(&mut world);
    assert!(ctl.restore_pending() && world.state.pending_restore());
    world.work_fails = false;
    world.now += 5000;
    ctl.tick(&mut world);
    assert_eq!(world.monitors[0].work, [0, 0, 2560, 1392]);
    assert!(!world.state.pending_restore());
}

#[test]
fn a_returning_masked_taskbar_restores_its_edge_after_a_transiently_incomplete_snapshot() {
    let (mut controller, mut world) = setup();
    controller.set_wanted(&mut world, true);
    let both_edges = world.masked_edges.clone();
    let mut primary = world.desktop.borrow_mut().remove(0);
    controller.tick(&mut world);
    assert_eq!(world.masked_edges, both_edges[1..]);
    primary.mask_owned = false;
    world.desktop.borrow_mut().insert(0, primary);
    controller.tick(&mut world);
    assert_eq!(world.masked_edges, both_edges[1..]);
    world.desktop.borrow_mut()[0].mask_owned = true;
    controller.tick(&mut world);
    assert_eq!(world.masked_edges, both_edges);
    assert_eq!(controller.status(), crate::tbctl::Status::Hidden(2));
    assert!(controller.holds_windows());
}
