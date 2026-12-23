//! Touch-director commands drive the overlay hub in the demo control room.

use cast_server::{apply_touch_command, OverlayHub, TouchCommand};

#[tokio::test]
async fn touch_commands_drive_the_demo_overlay_hub() {
    let hub = OverlayHub::default_demo();
    let before = hub.snapshot().await;
    assert_eq!(before.program_match_id.as_deref(), Some("m1"));
    assert_eq!(before.preview_match_id.as_deref(), Some("m2"));

    // Select match 3 (index 2) for preview, then TAKE swaps it onto program.
    assert!(apply_touch_command(&hub, TouchCommand::PreviewMatch { index: 2 }).await);
    assert_eq!(hub.snapshot().await.preview_match_id.as_deref(), Some("m3"));
    assert!(apply_touch_command(&hub, TouchCommand::Take).await);
    let after_take = hub.snapshot().await;
    assert_eq!(after_take.program_match_id.as_deref(), Some("m3"));
    assert_eq!(after_take.preview_match_id.as_deref(), Some("m1"));
    assert!(after_take
        .last_event
        .as_ref()
        .is_some_and(|e| e.description.contains("TOUCH TAKE")));

    // PANIC blocks TAKE and keeps the program match id.
    assert!(apply_touch_command(&hub, TouchCommand::PanicToggle).await);
    assert!(hub.snapshot().await.panic_active);
    assert!(!apply_touch_command(&hub, TouchCommand::Take).await);
    assert_eq!(hub.snapshot().await.program_match_id.as_deref(), Some("m3"));
    assert!(apply_touch_command(&hub, TouchCommand::PanicToggle).await);
    assert!(!hub.snapshot().await.panic_active);

    // Lower third shows, then hides; replay tag records an event; SFX and
    // out-of-range preview indexes leave the snapshot unchanged.
    assert!(apply_touch_command(&hub, TouchCommand::NextLowerThird).await);
    assert_eq!(
        hub.snapshot().await.lower_third.as_ref().map(|l| l.visible),
        Some(true)
    );
    assert!(apply_touch_command(&hub, TouchCommand::NextLowerThird).await);
    assert_eq!(
        hub.snapshot().await.lower_third.as_ref().map(|l| l.visible),
        Some(false)
    );
    assert!(apply_touch_command(&hub, TouchCommand::ReplayTag).await);
    assert!(hub
        .snapshot()
        .await
        .last_event
        .as_ref()
        .is_some_and(|e| e.description.contains("REPLAY TAGGED")));
    assert!(!apply_touch_command(&hub, TouchCommand::Sfx { pad_id: "horn".into() }).await);
    assert!(!apply_touch_command(&hub, TouchCommand::PreviewMatch { index: 99 }).await);
    // Previewing the match that is already on program is a no-op.
    assert!(!apply_touch_command(&hub, TouchCommand::PreviewMatch { index: 2 }).await);
}
