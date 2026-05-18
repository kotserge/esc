use esc_framework::prelude::*;

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn schedule_and_world_are_send_sync() {
    assert_send_sync::<Schedule>();
    assert_send_sync::<World>();
}
