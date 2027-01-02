use std::cell::Cell;

use super::*;

#[test]
fn refresh_ring_is_centered_on_the_spin_axis() {
    let icon = NSSize::new(15.0, 17.0);
    let draw = centered_refresh_draw_rect(icon, rect(0.0, 0.0, 22.0, 22.0));

    assert_eq!(draw, rect(4.0, 4.0, 15.0, 17.0));
    let ring_center = NSPoint::new(draw.origin.x + 7.0, draw.origin.y + 7.0);
    assert_eq!(ring_center, NSPoint::new(SPIN_PIVOT, SPIN_PIVOT));
}

#[test]
fn refresh_draw_rect_tracks_the_destination_origin_and_scale() {
    let icon = NSSize::new(15.0, 17.0);
    assert_eq!(
        centered_refresh_draw_rect(icon, rect(3.5, -2.0, 22.0, 22.0)),
        rect(7.5, 2.0, 15.0, 17.0)
    );
    assert_eq!(
        centered_refresh_draw_rect(icon, rect(3.5, -2.0, 44.0, 33.0)),
        rect(11.5, 4.0, 30.0, 25.5)
    );
}

#[test]
fn launch_at_login_enables_and_disables() {
    let current = Cell::new(SMAppServiceStatus::NotRegistered);
    let status_reads = Cell::new(0);
    let result = apply_launch_at_login(
        true,
        || {
            status_reads.set(status_reads.get() + 1);
            current.get()
        },
        || {
            current.set(SMAppServiceStatus::Enabled);
            Ok(())
        },
        || unreachable!(),
        || panic!("should not open settings"),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(current.get(), SMAppServiceStatus::Enabled);
    assert_eq!(status_reads.get(), 2);

    status_reads.set(0);
    let result = apply_launch_at_login(
        false,
        || {
            status_reads.set(status_reads.get() + 1);
            current.get()
        },
        || unreachable!(),
        || {
            current.set(SMAppServiceStatus::NotRegistered);
            Ok(())
        },
        || unreachable!(),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(current.get(), SMAppServiceStatus::NotRegistered);
    assert_eq!(status_reads.get(), 1);
}

#[test]
fn launch_at_login_opens_settings_when_approval_is_required() {
    let opened = Cell::new(false);
    let registered = Cell::new(false);
    let result = apply_launch_at_login(
        true,
        || SMAppServiceStatus::RequiresApproval,
        || {
            registered.set(true);
            Ok(())
        },
        || unreachable!(),
        || opened.set(true),
    );
    assert_eq!(result, Ok(()));
    assert!(opened.get());
    assert!(!registered.get());
}

#[test]
fn launch_at_login_handles_approval_and_races_after_register() {
    for register_result in [Ok(()), Err("denied".into())] {
        let opened = Cell::new(false);
        let calls = Cell::new(0);
        let result = apply_launch_at_login(
            true,
            || match calls.replace(calls.get() + 1) {
                0 => SMAppServiceStatus::NotRegistered,
                _ => SMAppServiceStatus::RequiresApproval,
            },
            || register_result,
            || unreachable!(),
            || opened.set(true),
        );
        assert_eq!(result, Ok(()));
        assert!(opened.get());
    }

    let calls = Cell::new(0);
    let result = apply_launch_at_login(
        true,
        || match calls.replace(calls.get() + 1) {
            0 => SMAppServiceStatus::NotRegistered,
            _ => SMAppServiceStatus::Enabled,
        },
        || Err("already registered".into()),
        || unreachable!(),
        || panic!("should not open settings"),
    );
    assert_eq!(result, Ok(()));
}

#[test]
fn launch_at_login_surfaces_real_register_error() {
    let result = apply_launch_at_login(
        true,
        || SMAppServiceStatus::NotRegistered,
        || Err("invalid signature".into()),
        || unreachable!(),
        || panic!("should not open settings"),
    );
    assert_eq!(result, Err("invalid signature".into()));
}

#[test]
fn launch_at_login_handles_disable_noop_race_and_errors() {
    let result = apply_launch_at_login(
        false,
        || SMAppServiceStatus::NotRegistered,
        || unreachable!(),
        || panic!("should not unregister"),
        || unreachable!(),
    );
    assert_eq!(result, Ok(()));

    let unregistered = Cell::new(false);
    let calls = Cell::new(0);
    let result = apply_launch_at_login(
        false,
        || match calls.replace(calls.get() + 1) {
            0 => SMAppServiceStatus::Enabled,
            _ => SMAppServiceStatus::NotRegistered,
        },
        || unreachable!(),
        || {
            unregistered.set(true);
            Err("job not found".into())
        },
        || unreachable!(),
    );
    assert_eq!(result, Ok(()));
    assert!(unregistered.get());

    let unregistered = Cell::new(false);
    let result = apply_launch_at_login(
        false,
        || SMAppServiceStatus::Enabled,
        || unreachable!(),
        || {
            unregistered.set(true);
            Err("permission denied".into())
        },
        || unreachable!(),
    );
    assert_eq!(result, Err("permission denied".into()));
    assert!(unregistered.get());

    let unregistered = Cell::new(false);
    let result = apply_launch_at_login(
        false,
        || SMAppServiceStatus::NotFound,
        || unreachable!(),
        || {
            unregistered.set(true);
            Err("lookup failed".into())
        },
        || unreachable!(),
    );
    assert_eq!(result, Err("lookup failed".into()));
    assert!(unregistered.get());
}
