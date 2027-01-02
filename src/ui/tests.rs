use super::connectors::sign_in_detail;
use super::transcript::{
    SegmentOptions, TRANSCRIPT_CACHE_LIMIT, chat_item, markdown_blocks, styled_text, table_columns,
    user_styled_text,
};
use super::*;
use crate::agents;
use crate::store::Store;
use crate::domain::{
    Message, MessageId, MessageOrigin, PeerDirection, PeerMessage, PeerNotice, PeerStatus,
    QueueEntryId, QueuedPeerMetadata, ThreadId, ToolStatus,
};
use std::sync::Arc;

#[cfg(all(target_os = "linux", feature = "wayland-file-drop"))]
#[test]
fn qt_zoom_keeps_text_layout_and_painting_at_the_same_scale() {
    let Some(snapshot) = std::env::var_os("AKERFLUX_TEST_QT_SNAPSHOT") else {
        return;
    };
    use i_slint_backend_testing::ElementHandle;
    use slint::LogicalSize;

    slint::BackendSelector::new()
        .backend_name("qt".into())
        .select()
        .unwrap();
    let ui = AppWindow::new().unwrap();
    crate::ui_scale::init(&ui, 135, true);
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    let items = Rc::new(VecModel::from(vec![
        ChatItem {
            kind: ItemKind::Tool,
            title: "Test command".into(),
            status: "ok".into(),
            ..Default::default()
        },
        ChatItem {
            kind: ItemKind::Thinking,
            text: "First line\nSecond line\nThird line\nFourth line\nLast thought with descenders gyp.".into(),
            thinking_overridden: true,
            ..Default::default()
        },
        chat_item(&Message::new(
            MessageId::new(1),
            None,
            MessageKind::Agent,
            "The same zoom applies to **formatted text**, [links](https://example.com) and `inline code`. Gridded geometry guides glyph placement. ".repeat(3),
        )),
    ]));
    ui.set_items(ModelRc::from(items.clone()));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Test conversation".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(LogicalSize::new(1280.0, 800.0));
    ui.show().unwrap();
    assert_eq!(ui.window().scale_factor(), 1.0);
    assert_eq!(ui.global::<Settings>().get_content_zoom(), 1.35);

    let composer = ElementHandle::find_by_element_id(&ui, "ChatPane::composer-viewport")
        .next()
        .expect("composer");
    ui.set_draft_text("First line\n\nThird line".into());
    let height = composer.size().height;
    ui.set_draft_text("First line\n\nThird line\nLast line with descenders gyp.".into());
    assert!(composer.size().height > height);

    let thinking_height = || {
        ElementHandle::find_by_element_type_name(&ui, "Thinking")
            .next()
            .expect("thinking block")
            .size()
            .height
    };
    ui.window().take_snapshot().expect("collapsed Qt frame");
    let collapsed_height = thinking_height();
    let mut expanded = items.row_data(1).unwrap();
    expanded.thinking_expanded = true;
    items.set_row_data(1, expanded);
    let image = ui.window().take_snapshot().expect("Qt snapshot");
    image::save_buffer(
        snapshot,
        image.as_bytes(),
        image.width(),
        image.height(),
        image::ColorType::Rgba8,
    )
    .expect("save Qt render");
    assert!(thinking_height() > collapsed_height);
}

#[cfg(akerflux_qt_wheel)]
#[test]
fn qt_native_chat_wheel_counts_full_and_fractional_detents() {
    if std::env::var_os("AKERFLUX_TEST_NATIVE_WHEEL").is_none() {
        return;
    }
    use i_slint_backend_testing::ElementHandle;
    use std::{cell::Cell, time::Instant};

    slint::BackendSelector::new()
        .backend_name("qt".into())
        .select()
        .unwrap();
    let ui = AppWindow::new().unwrap();
    crate::ui_scale::init(&ui, 100, true);
    super::wheel::attach(&ui);
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "native-wheel".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_items(ModelRc::new(VecModel::from(vec![ChatItem {
        kind: ItemKind::Notice,
        text: "Scrolling history\n".repeat(150).into(),
        ..Default::default()
    }])));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1260.0, 840.0));
    ui.show().unwrap();
    let row = ElementHandle::find_by_element_id(&ui, "TranscriptRow::transcript-row")
        .next()
        .expect("transcript row");
    let distance = Rc::new(Cell::new(0.0));
    let ready = Instant::now();
    let timer = Timer::default();
    let expected_distance = 324.0;
    {
        let ui = ui.as_weak();
        let distance = distance.clone();
        let start = Cell::new(None);
        let positioned = Cell::new(false);
        timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
            if let Some(y) = start.get() {
                let moved: f32 = y - row.absolute_position().y;
                if (moved - distance.replace(moved)).abs() >= 1.0 {
                    println!("native wheel distance {moved}");
                }
                if moved >= expected_distance || ready.elapsed() > Duration::from_secs(12) {
                    slint::quit_event_loop().unwrap();
                }
            } else if !positioned.get() && ready.elapsed() >= Duration::from_millis(150) {
                let ui = ui.unwrap();
                assert!(ui.invoke_scroll_chat_wheel(700.0, 500.0, 100000.0));
                positioned.set(true);
            } else if positioned.get() && ready.elapsed() >= Duration::from_millis(300) {
                start.set(Some(row.absolute_position().y));
                println!("ready for native wheel events");
            }
        });
    }
    slint::run_event_loop().unwrap();
    assert!((distance.get() - expected_distance).abs() <= 1.0);
}

#[test]
fn dictation_inserts_at_the_byte_caret_without_splitting_characters() {
    let insertion = insert_at_selection("abc def", 3, 3, "XYZ ");
    assert_eq!(insertion.text.as_str(), "abcXYZ  def");
    assert_eq!(insertion.cursor, 7);

    let selection = insert_at_selection("abc def", 6, 2, ">");
    assert_eq!(selection.text.as_str(), "ab>f");
    assert_eq!(selection.cursor, 3);

    let multibyte = insert_at_selection("Привет", 4, 7, "X");
    assert_eq!(multibyte.text.as_str(), "ПрXет");
    assert_eq!(multibyte.cursor, 5);

    let clamped = insert_at_selection("ok", 99, 99, "!");
    assert_eq!(clamped.text.as_str(), "ok!");
    assert_eq!(clamped.cursor, 3);

    let invalid = insert_at_selection("ok", -4, -4, "!");
    assert_eq!(invalid.text.as_str(), "!ok");
    assert_eq!(invalid.cursor, 1);
}

#[test]
fn queue_snapshots_compare_stable_ids_and_text() {
    let queue = QueueEntry {
        id: crate::domain::QueueEntryId::new(1),
        text: "one".into(),
        screenshots: Vec::new(),
        attachments: Vec::new(),
        host: false,
        after_turn: false,
        urgent: false,
        steer: None,
        steer_error: None,
    };
    let other = QueueEntry {
        id: crate::domain::QueueEntryId::new(2),
        text: "two".into(),
        screenshots: Vec::new(),
        attachments: Vec::new(),
        host: false,
        after_turn: false,
        urgent: false,
        steer: None,
        steer_error: None,
    };
    let model = VecModel::default();
    assert!(queue_matches(&model, &[]));
    let first = queue_row(&queue, None, false);
    let second = queue_row(&other, None, false);
    model.set_vec(vec![first.clone(), second.clone()]);
    assert!(queue_matches(&model, &[first.clone(), second.clone()]));
    assert!(!queue_matches(&model, &[second.clone(), first.clone()]));
    assert!(!queue_matches(
        &model,
        &[
            first,
            queue_row(
                &QueueEntry {
                    text: "edited".into(),
                    ..other
                },
                None,
                false
            ),
        ]
    ));
}

#[test]
fn peer_origin_renders_distinct_from_user_and_keeps_plain_clipboard() {
    use i_slint_backend_testing::ElementHandle;

    let payload = "**literal** [image 1]";
    let mut message = Message::new(MessageId::new(2), None, MessageKind::User, payload.into());
    message.origin = Some(MessageOrigin::Agent {
        thread: ThreadId::new(9),
        title: "Design".into(),
        role: Some("Design".into()),
        agent: "claude-code".into(),
    });
    message.peer = Some(PeerMessage {
        id: "peer-1".into(),
        direction: PeerDirection::Incoming,
        recipient_thread: ThreadId::new(14),
        status: PeerStatus::Delivered,
        turn: None,
        reason: None,
    });
    let item = chat_item(&message);
    assert_eq!(item.kind, ItemKind::Peer);
    assert_eq!(item.title, "Peer message");
    assert_eq!(item.text, payload);
    assert_eq!(item.peer_title, "Design");
    assert_eq!(item.peer_thread, "#9");
    assert_eq!(item.peer_role, "", "a role equal to the title stays hidden");
    assert_eq!(item.peer_agent, "Claude Code");
    assert_eq!(item.blocks.row_count(), 0, "peer payload is not Markdown");
    assert_eq!(item.user_text, slint::StyledText::default());

    let mut lead = message.clone();
    lead.origin = Some(MessageOrigin::Agent {
        thread: ThreadId::new(3),
        title: "Architect".into(),
        role: Some("Reviewer".into()),
        agent: "codex".into(),
    });
    let lead_item = chat_item(&lead);
    assert_eq!(lead_item.peer_title, "Architect");
    assert_eq!(lead_item.peer_role, "Reviewer");
    assert_eq!(lead_item.peer_agent, "Codex");

    let typed = Message::new(MessageId::new(1), None, MessageKind::User, payload.into());
    let typed_item = chat_item(&typed);
    assert_eq!(typed_item.kind, ItemKind::User);
    assert_eq!(
        typed_item.user_text,
        slint::StyledText::from_plain_text(payload)
    );
    assert_eq!(typed_item.peer_title, "");

    let mut receipt = Message::new(
        MessageId::new(3),
        None,
        MessageKind::User,
        "peer receipt".into(),
    );
    receipt.host = true;
    receipt.origin = Some(MessageOrigin::Host);
    receipt.peer = Some(PeerMessage {
        id: "peer-1".into(),
        direction: PeerDirection::Outgoing,
        recipient_thread: ThreadId::new(14),
        status: PeerStatus::Queued,
        turn: None,
        reason: None,
    });
    let receipt_item = chat_item(&receipt);
    assert_eq!(receipt_item.kind, ItemKind::Notice);
    assert_eq!(receipt_item.text, "peer receipt");
    assert_eq!(receipt_item.peer_title, "");

    let mut notice = Message::new(MessageId::new(4), None, MessageKind::Notice, String::new());
    notice.host = true;
    notice.origin = Some(MessageOrigin::Host);
    notice.peer_notice = Some(PeerNotice {
        sender_thread: ThreadId::new(9),
        recipient_thread: ThreadId::new(14),
        reason: "rate_limited".into(),
        count: 1,
        retry_after_ms: Some(42_000),
        started_at_ms: 0,
    });
    let notice_item = chat_item(&notice);
    assert_eq!(notice_item.kind, ItemKind::Notice);
    assert_eq!(notice_item.text, "");

    let queued = crate::domain::QueueEntry {
        id: QueueEntryId::new(4),
        text: "queued payload".into(),
        screenshots: Vec::new(),
        attachments: Vec::new(),
        host: false,
        after_turn: false,
        urgent: false,
        steer: None,
        steer_error: None,
    };
    let queued_peer = QueuedPeerMetadata {
        origin: message.origin.clone(),
        peer: Some(PeerMessage {
            id: "peer-1".into(),
            direction: PeerDirection::Incoming,
            recipient_thread: ThreadId::new(14),
            status: PeerStatus::Queued,
            turn: None,
            reason: None,
        }),
        peer_hops: Some(1),
        peer_chain: vec![ThreadId::new(9), ThreadId::new(14)],
    };
    let peer_row = queue_row(&queued, Some(&queued_peer), false);
    assert!(peer_row.peer);
    assert!(!peer_row.host);
    assert_eq!(peer_row.text, "queued payload");
    assert_eq!(peer_row.peer_title, "Design");
    assert_eq!(peer_row.peer_thread, "#9");
    assert_eq!(peer_row.peer_role, "");
    assert_eq!(peer_row.peer_agent, "Claude Code");
    let user_row = queue_row(&queued, None, false);
    assert!(!user_row.peer);
    assert_eq!(user_row.peer_title, "");
    assert_ne!(peer_row, user_row);

    let model = VecModel::from(vec![item.clone()]);
    let copied = super::markdown_selection::copy_selection(
        &model,
        &super::markdown_selection::Endpoint {
            row: 0,
            id: item.id.to_string(),
            segment: 0,
            offset: 0,
        },
        &super::markdown_selection::Endpoint {
            row: 0,
            id: item.id.to_string(),
            segment: 0,
            offset: i32::MAX,
        },
        &super::transcript::SegmentOptions::default(),
    );
    assert_eq!(copied, payload);

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(vec![
        ChatItem {
            id: "message-1".into(),
            kind: ItemKind::User,
            text: "typed".into(),
            user_text: user_styled_text("typed", &[]),
            ..Default::default()
        },
        item,
    ])));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Recipient".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    let peer = ElementHandle::find_by_element_type_name(&ui, "PeerMessage")
        .next()
        .expect("peer card");
    let user = ElementHandle::find_by_element_type_name(&ui, "UserMessage")
        .next()
        .expect("user bubble");
    assert!(
        peer.absolute_position().x < user.absolute_position().x,
        "the peer card is left-aligned while the user bubble stays right-aligned"
    );
    ElementHandle::find_by_element_id(&ui, "PeerMessage::peer-text")
        .next()
        .expect("peer payload uses the selectable plain-text row");

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_copy_chat();
    assert_eq!(
        clipboard_text(&ui),
        "**User:**\ntyped\n\n**Peer:**\n**literal** [image 1]"
    );
    assert!(!selection.get_active());
    assert_eq!(selection.get_checked_count(), 0);
}

#[test]
fn queued_peer_is_marked_and_hides_user_actions() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Recipient".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_queue(ModelRc::new(VecModel::from(vec![
        Queued {
            id: "queue-1".into(),
            text: "peer payload".into(),
            preview: "peer payload".into(),
            peer: true,
            peer_title: "Design".into(),
            peer_thread: "#9".into(),
            peer_agent: "Claude Code".into(),
            ..Default::default()
        },
        Queued {
            id: "queue-2".into(),
            text: "typed".into(),
            preview: "typed".into(),
            ..Default::default()
        },
    ])));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "QueueRow::queue-preview").count(),
        2,
        "both payloads stay visible"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "QueueRow::sender-badge").count(),
        1,
        "only the peer row carries sender provenance"
    );
    for id in [
        "send-now-button",
        "edit-queue-button",
        "cancel-queue-button",
    ] {
        assert_eq!(
            ElementHandle::find_by_element_id(&ui, &format!("QueueRow::{id}")).count(),
            1,
            "peer rows omit the user queue action {id}"
        );
    }
}

#[test]
fn thread_snapshots_update_changed_rows_only() {
    let thread = Thread {
        id: "thread-1".into(),
        title: "One".into(),
        agent: "OpenCode".into(),
        folder: "".into(),
        running: false,
        workspace_editable: false,
        state: "idle".into(),
        ..Default::default()
    };
    let model = VecModel::default();
    sync_rows(&model, vec![thread.clone()]);
    sync_rows(&model, vec![thread.clone()]);
    assert_eq!(model.row_data(0), Some(thread.clone()));
    let mut running = thread;
    running.running = true;
    running.state = "running".into();
    sync_rows(&model, vec![running.clone()]);
    assert_eq!(model.row_count(), 1);
    assert_eq!(model.row_data(0), Some(running));
}

#[test]
fn spaced_markdown_items_keep_numbering_and_nested_text() {
    let blocks = markdown_blocks("5. **First**\n   - Nested\n6. Second");
    let rendered: Vec<_> = blocks
        .iter()
        .map(|block| {
            assert_eq!(block.kind, "list-item");
            i_slint_core::styled_text::get_raw_text(&block.rich_text).into_owned()
        })
        .collect();
    assert_eq!(rendered.len(), 2);
    assert!(rendered[0].starts_with("5. First"));
    assert!(rendered[0].contains("Nested"));
    assert_eq!(rendered[1], "6. Second");
}

#[test]
fn user_text_stays_literal_and_only_markers_are_styled() {
    let text = "  *not bold* _not italic_\n[image 1] and [x](y)\n\nlast line\t\n";
    let markers = vec!["[image 1]".to_owned()];
    let styled = user_styled_text(text, &markers);
    assert_eq!(
        i_slint_core::styled_text::get_raw_text(&styled),
        text,
        "user text must round-trip byte for byte"
    );
    assert_ne!(
        styled,
        slint::StyledText::from_plain_text(text),
        "the marker gets a link span"
    );
    let plain = user_styled_text(text, &[]);
    assert_eq!(plain, slint::StyledText::from_plain_text(text));
}

#[test]
fn user_typed_brackets_without_attachments_stay_plain() {
    let text = "typed [plain text] and [image 1]";
    let message = Message::new(MessageId::new(1), None, MessageKind::User, text.into());
    let item = chat_item(&message);
    assert_eq!(item.markers.row_count(), 0);
    assert_eq!(item.user_text, slint::StyledText::from_plain_text(text));
}

#[test]
fn marker_hover_hit_tests_only_link_spans() {
    ensure_testing_backend();
    let marker = "[image 1]";
    let text = format!("{marker} plus plain text");
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(vec![ChatItem {
        id: "message-1".into(),
        kind: ItemKind::User,
        text: text.clone().into(),
        user_text: user_styled_text(&text, &[marker.to_owned()]),
        markers: ModelRc::new(VecModel::from(vec![SharedString::from(marker)])),
        ..Default::default()
    }])));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    let text_element =
        i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "MarkdownText")
            .next()
            .expect("user message text");
    let origin = text_element.absolute_position();
    let size = text_element.size();
    let selection = ui.global::<MarkdownSelection>();
    let marker_point = slint::LogicalPosition::new(origin.x + 4.0, origin.y + size.height / 2.0);
    assert_eq!(selection.invoke_marker_at(marker_point), marker);
    let plain_point =
        slint::LogicalPosition::new(origin.x + size.width - 4.0, origin.y + size.height / 2.0);
    assert_eq!(selection.invoke_marker_at(plain_point), "");
}

#[cfg(unix)]
#[test]
fn agent_files_open_from_a_thumbnail_or_the_same_link_and_keep_diff_separate() {
    use i_slint_backend_testing::ElementHandle;
    use i_slint_backend_testing::testing_backend::TestingWindow;
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::{BuiltInMouseCursor, PointerEventKind};
    use i_slint_core::window::WindowInner;
    use slint::platform::{PointerEventButton, WindowEvent};

    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().canonicalize().unwrap().join(".tmp");
    std::fs::create_dir(&folder).unwrap();
    let screenshot = folder.join("issue-29-design.png");
    image::RgbaImage::new(12, 9).save(&screenshot).unwrap();
    let path = screenshot.to_str().unwrap();
    let notes = folder.join("test notes.txt");
    std::fs::write(&notes, "Review notes").unwrap();
    let report = folder.join("report.pdf");
    std::fs::write(&report, "%PDF").unwrap();
    let controller = transcript_controller();
    let thread = controller.borrow_mut().create_thread(AgentId::OpenCode, dir.path());
    let reply = format!(
        "See [скриншот]({path}), [notes](<akerflux-file:{}>), [report](<akerflux-file:{}>) or [review](akerflux-diff:{path}).",
        notes.display(),
        report.display(),
    );
    controller.borrow_mut().test_seed_transcript(thread, vec![transcript_message(1, MessageKind::Agent, reply)]);
    controller.borrow_mut().select(thread);
    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1000., 700.));
    ui.show().unwrap();
    let until = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !condition() {
            bridge.pump(&ui);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(32));
            assert!(Instant::now() < deadline, "preview state: {}", ui.get_attachment_preview_text());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let files = ui.get_items().row_data(0).unwrap().files;
    assert_eq!(files.row_count(), 3);
    until(&|| files.row_data(0).unwrap().thumbnail.size().width > 0);
    assert!(!ui.get_attachment_preview_open());
    let selection = ui.global::<MarkdownSelection>();
    let text = ElementHandle::find_by_element_type_name(&ui, "MarkdownText").next().unwrap();
    let origin = text.absolute_position();
    let point = |dx: f32| slint::LogicalPosition::new(origin.x + dx, origin.y + text.size().height / 2.);
    assert_eq!(selection.invoke_link_at(point(2.)), "");
    let start = (0..160).find(|x| selection.invoke_link_at(point(*x as f32)) == path)
        .expect("hit the Cyrillic label") as f32;
    let down = point(start + 4.);
    let up = point(start + 6.);
    assert_eq!(selection.invoke_link_at(up), path);
    selection.invoke_pointer(PointerEventKind::Down, down, true);
    assert_eq!(selection.invoke_pointer(PointerEventKind::Up, up, false), "");
    selection.invoke_pointer(PointerEventKind::Down, down, false);
    selection.invoke_pointer(PointerEventKind::Move, point(start + 25.), false);
    assert_eq!(selection.invoke_pointer(PointerEventKind::Up, up, false), "");
    selection.invoke_pointer(PointerEventKind::Down, down, false);
    selection.invoke_pointer(PointerEventKind::Cancel, down, false);
    assert_eq!(selection.invoke_pointer(PointerEventKind::Up, up, false), "");
    let adapter = WindowInner::from_pub(ui.window()).window_adapter();
    let native = adapter.internal(i_slint_core::InternalToken).unwrap();
    let testing = (native as &dyn std::any::Any).downcast_ref::<TestingWindow>().unwrap();
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: point(2.) });
    assert_eq!(testing.mouse_cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Text));
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: down });
    assert_eq!(testing.mouse_cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer));
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: down, button });
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: up });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: up, button });
    assert!(ui.get_attachment_preview_open(), "a small movement stays a click");
    until(&|| ui.get_attachment_preview_kind() == "image");
    assert_eq!(ui.get_attachment_preview_image().size().width, 12);
    assert!(!ui.get_right_visible());
    ui.invoke_attachment_preview_close();

    for (name, kind) in [("issue-29-design.png", "image"), ("test notes.txt", "text")] {
        ElementHandle::find_by_accessible_label(&ui, &format!("Preview {name}")).next()
            .expect("file card").mock_single_click(button);
        assert!(ui.get_attachment_preview_open());
        until(&|| ui.get_attachment_preview_can_open());
        assert_eq!(ui.get_attachment_preview_kind(), kind);
        assert_eq!(ui.get_attachment_preview_title(), name);
        // Both open where they are, so nothing speaks of a copy.
        assert_eq!(ui.get_attachment_preview_copy_note(), "");
        assert!(ElementHandle::find_by_accessible_label(&ui, "Open in system app").next().is_some());
        if kind == "text" {
            assert_eq!(ui.get_attachment_preview_text(), "Review notes");
            // A file can be replaced while the modal is open.
            std::fs::write(&notes, "#!/bin/sh\n").unwrap();
            ui.invoke_attachment_preview_external();
            until(&|| ui.get_attachment_preview_text().contains("cannot be opened"));
            assert!(!ui.get_attachment_preview_can_open());
        }
        ui.invoke_attachment_preview_close();
        assert!(!ui.get_attachment_preview_can_open());
    }
    ElementHandle::find_by_accessible_label(&ui, "Preview report.pdf").next()
        .expect("file card").mock_single_click(button);
    until(&|| ui.get_attachment_preview_can_open());
    assert_eq!(ui.get_attachment_preview_copy_note(), "Copy: edits to it do not reach the original file.");
    assert!(ElementHandle::find_by_accessible_label(&ui, "Open a copy in system app").next().is_some());
    ui.invoke_attachment_preview_close();
    assert!(selection.invoke_open_file_link(format!("akerflux-diff:{path}").into()));
    assert_eq!(ui.get_right_tab(), 2);
    until(&|| ui.global::<GitPanelModel>().get_diff_link_location() == ".tmp/issue-29-design.png");
    assert!(!ui.get_attachment_preview_open());
    assert!(!selection.invoke_open_file_link("https://example.com/shot.png".into()));
    for invalid in ["file://other/work/file.exe", "akerflux-file:relative", "javascript:void(0)"] {
        assert!(selection.invoke_open_file_link(invalid.into()));
        assert!(!ui.get_attachment_preview_open());
    }
}

#[test]
fn the_roles_link_opens_the_transcripts_project_from_a_worktree() {
    use i_slint_backend_testing::{ElementHandle, testing_backend::TestingWindow};
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    use i_slint_core::window::WindowInner;
    use slint::platform::{PointerEventButton, WindowEvent};

    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let worktree = dir.path().join("worktree");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&worktree).unwrap();
    let store = Store::new(dir.path().join("state.json"));
    let mut state = crate::store::PersistedState::empty(UiSettings::default());
    let id = state.ids.thread();
    let mut chat = crate::domain::Thread::new(id, "Worktree chat", &project, AgentId::OpenCode);
    chat.worktree = Some(crate::worktrees::ChatWorktree {
        name: "worktree".into(),
        project: project.clone(),
        folder: worktree,
    });
    let link = "akerflux-settings:roles";
    chat.messages.push(Message::new(
        state.ids.message(),
        None,
        MessageKind::Agent,
        format!("[Set up roles]({link})"),
    ));
    state.threads.push(chat);
    state.selection = Some(id);
    store.save(&state).unwrap();
    let controller = Rc::new(RefCell::new(Controller::load(Some(store), desktop_action_launch())));
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1000., 700.));
    ui.show().unwrap();

    let settings = ui.global::<ProjectSettingsModel>();
    assert!(!settings.get_open());
    let selection = ui.global::<MarkdownSelection>();
    assert!(selection.invoke_open_file_link("akerflux-settings:roles?project=other".into()));
    assert!(!settings.get_open());

    let text = ElementHandle::find_by_element_type_name(&ui, "MarkdownText").next().unwrap();
    let origin = text.absolute_position();
    let position = (0..text.size().width as i32)
        .map(|x| slint::LogicalPosition::new(origin.x + x as f32, origin.y + text.size().height / 2.))
        .find(|position| selection.invoke_link_at(*position) == link)
        .expect("hit the roles link");
    let position = slint::LogicalPosition::new(position.x + 4., position.y);
    let adapter = WindowInner::from_pub(ui.window()).window_adapter();
    let native = adapter.internal(i_slint_core::InternalToken).unwrap();
    let testing = (native as &dyn std::any::Any).downcast_ref::<TestingWindow>().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    assert_eq!(testing.mouse_cursor(), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer));

    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    assert!(settings.get_open());
    assert_eq!(settings.get_tab(), super::project_storage::ROLES);
    assert_eq!(settings.get_path(), project.to_str().unwrap());
    assert!(settings.get_error().is_empty());
}

#[test]
fn settings_links_open_each_project_and_global_page() {
    ensure_testing_backend();
    let project = tempfile::tempdir().unwrap();
    let controller = transcript_controller();
    controller.borrow_mut().create_thread(AgentId::OpenCode, project.path());
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    let settings = ui.global::<ProjectSettingsModel>();
    let links = ui.global::<MarkdownSelection>();
    let project_pages = ["access", "mcp", "skills", "aliases", "roles", "notes", ".akerflux", "git", "issues"];
    for (index, page) in project_pages.into_iter().enumerate() {
        assert!(links.invoke_open_file_link(format!("akerflux-settings:project/{page}").into()));
        assert!(settings.get_open() && settings.get_folder_scope(), "{page}");
        assert_eq!(settings.get_path(), project.path().to_str().unwrap(), "{page}");
        assert_eq!(settings.get_tab(), index as i32, "{page}");
        assert!(!settings.get_worktrees_open(), "{page}");
        assert!(!ui.get_settings_open(), "{page}");
    }
    assert!(links.invoke_open_file_link("akerflux-settings:project/worktrees".into()));
    assert_eq!(settings.get_tab(), 7);
    assert!(settings.get_worktrees_open());

    let global_pages = ["general", "appearance", "agents", "skills", "voice", "mcp", "access", "servers", "shortcuts"];
    for (index, page) in global_pages.into_iter().enumerate() {
        assert!(links.invoke_open_file_link(format!("akerflux-settings:global/{page}").into()));
        assert!(ui.get_settings_open(), "{page}");
        assert_eq!(ui.get_settings_page(), index as i32, "{page}");
        assert!(!settings.get_open(), "{page}");
    }
    assert!(links.invoke_open_file_link("akerflux-settings:global/access-rules".into()));
    assert!(settings.get_open() && settings.get_global_scope());
    assert_eq!(settings.get_tab(), 0);
    assert!(!ui.get_settings_open());
}

#[test]
fn composer_keys_follow_the_shortcuts_chosen_in_settings() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::{Key, PointerEventButton, WindowEvent};

    let (ui, bridge) = scroll_window(Vec::new());
    let sent = Rc::new(RefCell::new(Vec::new()));
    ui.on_send({
        let sent = sent.clone();
        move |text| {
            sent.borrow_mut().push(format!("send:{text}"));
            false
        }
    });
    ui.on_send_all({
        let sent = sent.clone();
        move |text| {
            sent.borrow_mut().push(format!("steer:{text}"));
            false
        }
    });
    let chord = |held: &[Key], key: SharedString| {
        for modifier in held {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: (*modifier).into() });
        }
        press_keys(&ui, &[key]);
        for modifier in held {
            ui.window().dispatch_event(WindowEvent::KeyReleased { text: (*modifier).into() });
        }
    };
    let type_into_composer = || {
        ElementHandle::find_by_element_id(&ui, "ChatPane::input")
            .next()
            .unwrap()
            .mock_single_click(PointerEventButton::Left);
        ui.set_draft_text("hello".into());
    };
    let enter: SharedString = Key::Return.into();
    let taken = || sent.borrow_mut().drain(..).collect::<Vec<String>>();

    type_into_composer();
    chord(&[], enter.clone());
    chord(&[Key::Control], enter.clone());
    assert_eq!(taken(), ["send:hello", "steer:hello"]);
    chord(&[Key::Shift], enter.clone());
    assert!(taken().is_empty());
    assert!(ui.get_draft_text().contains('\n'), "Shift+Enter adds a line");

    let keymap = ui.global::<Keymap>();
    let button = |label: &str| {
        ElementHandle::find_by_accessible_label(&ui, label)
            .next()
            .unwrap_or_else(|| panic!("{label}"))
            .invoke_accessible_default_action();
        scroll_frame();
    };
    ui.set_settings_page(8);
    ui.set_settings_open(true);
    scroll_frame();
    button("Change the keys of Interrupt and send");
    assert_eq!(keymap.get_recording(), "steer");
    chord(&[], enter.clone());
    assert_eq!(keymap.get_error(), "Enter is already used by Send or queue.");
    chord(&[Key::Control], "j".into());
    assert_eq!(keymap.get_recording(), "");
    assert_eq!(keymap.get_send_all().label, "Ctrl+J");
    assert!(keymap.get_send_all().changed);
    assert_eq!(bridge.controller.borrow().ui_settings().shortcuts["steer"], "Ctrl+J");
    assert!(ui.get_settings_open());

    button("Change the keys of Send or queue");
    chord(&[], Key::Escape.into());
    assert_eq!(keymap.get_recording(), "");
    assert!(ui.get_settings_open(), "Esc only gives up the recording");
    chord(&[], Key::Escape.into());
    assert!(!ui.get_settings_open(), "then it closes Settings");

    type_into_composer();
    chord(&[Key::Control], enter.clone());
    assert!(taken().is_empty(), "the old keys do nothing");
    chord(&[Key::Control], "j".into());
    assert_eq!(taken(), ["steer:hello"]);

    ui.set_settings_open(true);
    scroll_frame();
    button("Restore the default keys of Interrupt and send");
    assert_eq!(keymap.get_send_all().label, "Ctrl+Enter");
    assert!(bridge.controller.borrow().ui_settings().shortcuts.is_empty());
}

#[test]
fn clicking_a_thumbnail_previews_the_matching_attachment() {
    use crate::domain::{Attachment, AttachmentContent, Screenshot};

    ensure_testing_backend();
    let launch: crate::app::LaunchProvider =
        Arc::new(|_| Err(crate::agents::LaunchError::Disabled));
    let mut controller = Controller::load(None, launch);
    let thread = controller.create_thread(AgentId::OpenCode, transcript_workspace());
    let png = |color: [u8; 4]| {
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba(color));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        Screenshot::from_png(&bytes)
    };
    let first = "[image 1]";
    let second = "[image 2]";
    let mut message = Message::new(
        MessageId::new(1),
        None,
        MessageKind::User,
        format!("first {first} second {second}"),
    );
    for (marker, color) in [(first, [255, 0, 0, 255]), (second, [0, 0, 255, 255])] {
        message.attachments.push(Attachment {
            marker: marker.into(),
            content: AttachmentContent::Image(png(color)),
        });
    }
    controller.test_seed_transcript(thread, vec![message]);
    controller.select(thread);

    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(
        &ui,
        Rc::new(RefCell::new(controller)),
        Rc::new(VecModel::default()),
    );
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(100));

    let thumbnails = i_slint_backend_testing::ElementHandle::find_by_element_id(
        &ui,
        "UserMessage::thumbnail-ta",
    )
    .collect::<Vec<_>>();
    assert_eq!(thumbnails.len(), 2);
    thumbnails[1].mock_single_click(slint::platform::PointerEventButton::Left);
    assert!(ui.get_attachment_preview_open());
    assert_eq!(ui.get_attachment_preview_kind(), "image");
    assert_eq!(ui.get_attachment_preview_detail(), second);
}

#[test]
fn plain_marker_click_still_opens_the_preview() {
    use crate::domain::{Attachment, AttachmentContent, Screenshot};
    use i_slint_core::items::PointerEventKind;

    ensure_testing_backend();
    let launch: crate::app::LaunchProvider =
        Arc::new(|_| Err(crate::agents::LaunchError::Disabled));
    let mut controller = Controller::load(None, launch);
    let thread = controller.create_thread(AgentId::OpenCode, transcript_workspace());
    let marker = "[image 1]";
    let text = format!("prefix {marker} suffix");
    let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    let mut message = Message::new(MessageId::new(1), None, MessageKind::User, text);
    message.attachments.push(Attachment {
        marker: marker.into(),
        content: AttachmentContent::Image(Screenshot::from_png(&bytes)),
    });
    controller.test_seed_transcript(thread, vec![message]);
    controller.select(thread);

    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(
        &ui,
        Rc::new(RefCell::new(controller)),
        Rc::new(VecModel::default()),
    );
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(100));

    let text_element =
        i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "MarkdownText")
            .next()
            .expect("user message text");
    let origin = text_element.absolute_position();
    let size = text_element.size();
    let selection = ui.global::<MarkdownSelection>();
    let y = origin.y + size.height / 2.0;
    let mut point = None;
    let mut x = origin.x + 1.0;
    while x < origin.x + size.width {
        let candidate = slint::LogicalPosition::new(x, y);
        if selection.invoke_marker_at(candidate) == marker {
            point = Some(candidate);
            break;
        }
        x += 2.0;
    }
    let point = point.expect("point inside the marker");
    selection.invoke_pointer(PointerEventKind::Down, point, false);
    selection.invoke_pointer(PointerEventKind::Up, point, false);
    assert!(ui.get_attachment_preview_open());
    assert_eq!(ui.get_attachment_preview_detail(), marker);
    let span = selection.invoke_span("message-1".into(), 0, 0, 0);
    assert_eq!(span.from, span.to, "a plain click leaves no selection");
}

#[test]
fn agent_messages_render_markdown_blocks_without_raw_markup() {
    let markdown = concat!(
        "**Текст**: текст.\n\n",
        "## Новости\n\n",
        "| Сегмент | Что вышло |\n",
        "| --- | --- |\n",
        "| **Desktop** | [Ryzen](https://amd.com) |"
    );
    let message = Message::new(
        crate::domain::MessageId::new(1),
        None,
        MessageKind::Agent,
        markdown.into(),
    );
    let item = chat_item(&message);
    assert_eq!(item.text, markdown);
    let blocks = item.blocks.iter().collect::<Vec<_>>();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].kind, "paragraph");
    assert_eq!(
        blocks[0].rich_text,
        slint::StyledText::from_markdown("**Текст**: текст.").expect("supported inline Markdown")
    );
    assert_eq!(blocks[1].kind, "heading");
    assert_eq!(blocks[1].level, 2);
    assert_eq!(
        blocks[1].rich_text,
        slint::StyledText::from_markdown("**Новости**").expect("heading")
    );
    assert_eq!(blocks[2].kind, "table");
    let rows = blocks[2].rows.iter().collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].header);
    let header = rows[0].cells.iter().collect::<Vec<_>>();
    assert_eq!(
        header[0].rich_text,
        slint::StyledText::from_markdown("**Сегмент**").expect("header")
    );
    let body = rows[1].cells.iter().collect::<Vec<_>>();
    assert_eq!(
        body[1].rich_text,
        slint::StyledText::from_markdown("[Ryzen](https://amd.com)").expect("link")
    );
}

fn table_test_row(header: bool, cells: &[&str]) -> crate::markdown::TableRow {
    crate::markdown::TableRow {
        header,
        cells: cells.iter().map(|cell| (*cell).to_owned()).collect(),
    }
}

#[test]
fn table_columns_keep_labels_compact_and_stretch_long_text() {
    let rows = vec![
        table_test_row(true, &["Узел", "Роль"]),
        table_test_row(
            false,
            &["Десктоп", "Полная реплика: метаданные и все чанки"],
        ),
        table_test_row(
            false,
            &[
                "Телефон",
                "Частичная реплика: все метаданные, чанки только по запросу",
            ],
        ),
        table_test_row(
            false,
            &[
                "VPS",
                "Полная слепая реплика: хранит чанки и журнал, но ключей не имеет",
            ],
        ),
    ];
    let columns = table_columns(&rows);
    assert_eq!(columns.min_widths.len(), 2);
    assert!(
        columns.min_widths[0] < columns.min_widths[1],
        "label column should keep a smaller minimum: {:?}",
        columns.min_widths
    );
    assert!(
        columns
            .min_widths
            .iter()
            .all(|width| (48.0..=220.0).contains(width))
    );
    assert!(
        columns.stretches[0] < columns.stretches[1],
        "long text column should get more leftover width: {:?}",
        columns.stretches
    );
    let shares: f32 = columns.min_width_shares.iter().sum();
    assert!((shares - 1.0).abs() < 1e-6);
}

#[test]
fn table_columns_cap_a_single_huge_token() {
    let huge = "x".repeat(500);
    let columns = table_columns(&[table_test_row(false, &[&huge])]);
    assert_eq!(columns.min_widths, vec![220.0]);
    assert_eq!(columns.stretches, vec![48.0]);
}

#[test]
fn table_columns_share_the_minimum_budget_across_many_columns() {
    let cells = (0..8)
        .map(|index| format!("column {index}"))
        .collect::<Vec<_>>();
    let cells = cells.iter().map(String::as_str).collect::<Vec<_>>();
    let columns = table_columns(&[table_test_row(true, &cells)]);
    assert_eq!(columns.min_widths.len(), 8);
    assert!(
        columns
            .min_widths
            .iter()
            .all(|width| (48.0..=220.0).contains(width))
    );
    let shares: f32 = columns.min_width_shares.iter().sum();
    assert!((shares - 1.0).abs() < 1e-6);
    assert!(columns.stretches.iter().all(|stretch| *stretch >= 1.0));
}

#[test]
fn table_columns_measure_cjk_wider_than_cyrillic() {
    let columns = table_columns(&[table_test_row(false, &["中文字符", "Те"])]);
    assert_eq!(columns.min_widths.len(), 2);
    assert!(
        columns.min_widths[0] > columns.min_widths[1],
        "CJK glyphs take a full em: {:?}",
        columns.min_widths
    );
    assert_eq!(columns.min_widths[1], 48.0);
}

#[test]
fn table_blocks_carry_column_layout_metrics() {
    let blocks =
        markdown_blocks("| Узел | Роль |\n|---|---|\n| VPS | Длинное описание роли с переносом |")
            .iter()
            .collect::<Vec<_>>();
    let block = &blocks[0];
    assert_eq!(block.kind, "table");
    assert_eq!(block.columns, 2);
    let rows = block.rows.iter().collect::<Vec<_>>();
    let first = rows[0].cells.iter().collect::<Vec<_>>();
    assert!(first[0].min_width < first[1].min_width);
    assert!(first[0].stretch <= first[1].stretch);
    assert!(first[0].min_width_share < first[1].min_width_share);
}

#[test]
fn tool_details_show_the_full_command_once_and_keep_other_fields() {
    let mut message = Message::new(
        crate::domain::MessageId::new(2),
        None,
        MessageKind::Tool,
        "first line\nsecond line".into(),
    );
    message.tool = Some(crate::domain::ToolState {
        title: "Run a command".into(),
        status: ToolStatus::Completed,
        raw_input: Some(r#"{"command":"printf hello\nprintf world","cwd":"/workspace"}"#.into()),
        raw_output: Some("raw output\nwithout truncation".into()),
    });
    let item = chat_item(&message);
    let body = item.tool_content.row_data(0).unwrap();
    assert_eq!(
        body.details,
        "Input\n{\n  \"cwd\": \"/workspace\"\n}\n\nRaw output\nraw output\nwithout truncation\n\nContent\nfirst line\nsecond line"
    );
    assert_eq!(body.command, "printf hello\nprintf world");
    assert_eq!(item.title, "Run a command");
}

#[test]
fn first_line_skips_blank_lines_and_marks_more_content() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    let first_line = |text: &str| ui.global::<Logic>().invoke_first_line(text.into());
    assert_eq!(first_line("\n \nfirst  \n\nsecond").as_str(), "first …");
    assert_eq!(first_line("first\n \n").as_str(), "first");
    assert_eq!(first_line(" \n\t").as_str(), "");
}

#[test]
fn config_option_view_preserves_ids_groups_and_selection() {
    let option = crate::app::ConfigOption {
        id: "model".into(),
        label: "Model".into(),
        description: Some("Adapter model".into()),
        category: "model".into(),
        legacy_mode: false,
        legacy_model: false,
        control: ConfigControl::Select {
            current: "gpt-5".into(),
            choices: vec![
                crate::app::ConfigChoice {
                    value: "claude-sonnet".into(),
                    label: "Claude Sonnet".into(),
                    group: "Anthropic".into(),
                },
                crate::app::ConfigChoice {
                    value: "gpt-5".into(),
                    label: "GPT-5".into(),
                    group: "OpenAI".into(),
                },
                crate::app::ConfigChoice {
                    value: "gpt-5-mini".into(),
                    label: "GPT-5 mini".into(),
                    group: "OpenAI".into(),
                },
            ],
        },
    };
    let view = config_option(&option);
    assert_eq!(view.id, "model");
    assert_eq!(view.label, "Model");
    assert_eq!(view.category, "model");
    assert_eq!(view.description, "Adapter model");
    assert_eq!(view.current_index, 1);
    assert_eq!(view.value, "gpt-5");
    assert_eq!(view.value_label, "GPT-5");
    assert_eq!(
        view.values.iter().collect::<Vec<_>>(),
        ["claude-sonnet", "gpt-5", "gpt-5-mini"]
    );
    assert_eq!(
        view.groups.iter().collect::<Vec<_>>(),
        ["Anthropic", "OpenAI", "OpenAI"]
    );
    assert_eq!(view.group_count, 2);
}

#[test]
fn edit_submission_releases_the_shared_controller_borrow() {
    let controller: Shared<Controller> = Rc::new(RefCell::new(Controller::load(
        None,
        Arc::new(agents::launch_for),
    )));
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, "/workspace");
    let submission = submit_edit(
        &controller,
        thread,
        "Renamed".into(),
        AgentId::OpenCode,
        false,
    );
    assert!(submission.result.is_ok());
    assert!(!submission.pending);
    assert!(submission.error.is_none());
    assert_eq!(
        controller.borrow().thread(thread).expect("thread").title,
        "Renamed"
    );
}

#[test]
fn edit_dialog_stays_open_until_a_submitted_target_commits() {
    let mut controller = Controller::load(None, Arc::new(agents::launch_for));
    let thread = controller.create_thread(AgentId::OpenCode, "/workspace");
    assert!(
        !edit_change_committed(&controller, thread, None),
        "opening the dialog must not close it"
    );
    assert!(edit_change_committed(
        &controller,
        thread,
        Some(AgentId::OpenCode)
    ));
    assert!(
        !edit_change_committed(&controller, thread, Some(AgentId::Codex)),
        "a prepared CLI change closes only after the binding commits"
    );
}

#[test]
fn sign_in_instructions_name_the_harness_location() {
    let codex = sign_in_detail(AgentId::Codex, "codex-acp", None);
    assert!(codex.contains("on this computer"), "{codex}");
    assert!(codex.contains("codex login"), "{codex}");

    let remote = sign_in_detail(AgentId::Antigravity, "/managed/agy", Some("buildbox"));
    assert!(remote.contains("on the server buildbox"), "{remote}");
    assert!(remote.contains("/managed/agy acp --login"), "{remote}");
    assert!(remote.contains("GEMINI_API_KEY"), "{remote}");
    assert!(!remote.contains("Sign in with Google"), "{remote}");
}

#[test]
fn new_thread_agent_resolves_enabled_agents_by_stable_id() {
    let mut controller = Controller::load(None, Arc::new(agents::launch_for));
    let selected = controller.create_thread(AgentId::OpenCode, "/workspace");
    let configs = VecModel::from(vec![
        AgentConfig {
            id: "opencode".into(),
            name: "OpenCode".into(),
            enabled: false,
            ..Default::default()
        },
        AgentConfig {
            id: "codex".into(),
            name: "Codex".into(),
            enabled: true,
            ..Default::default()
        },
    ]);
    assert_eq!(
        new_thread_agent(&controller, &configs),
        Some(AgentId::Codex)
    );
    assert_eq!(controller.selection(), Some(selected));

    let mut settings = controller.ui_settings().clone();
    settings.default_agent = Some(AgentId::OpenCode);
    controller.set_ui_settings(settings);
    assert_eq!(
        new_thread_agent(&controller, &configs),
        Some(AgentId::Codex),
        "a disabled default is ignored"
    );

    let mut opencode = configs.row_data(0).expect("OpenCode config");
    opencode.enabled = true;
    configs.set_row_data(0, opencode);
    let mut settings = controller.ui_settings().clone();
    settings.default_agent = Some(AgentId::Codex);
    controller.set_ui_settings(settings);
    assert_eq!(
        new_thread_agent(&controller, &configs),
        Some(AgentId::Codex),
        "the enabled default wins over the current thread"
    );
}

#[test]
fn diff_references_follow_the_displayed_snapshot() {
    let lines = vec![
        DiffLine {
            kind: 3,
            old_no: "".into(),
            new_no: "".into(),
            text: "@@ -10,3 +10,4 @@".into(),
            ..Default::default()
        },
        DiffLine {
            kind: 0,
            old_no: "10".into(),
            new_no: "10".into(),
            text: "context".into(),
            ..Default::default()
        },
        DiffLine {
            kind: 2,
            old_no: "11".into(),
            new_no: "".into(),
            text: "removed".into(),
            ..Default::default()
        },
        DiffLine {
            kind: 1,
            old_no: "".into(),
            new_no: "11".into(),
            text: "added".into(),
            ..Default::default()
        },
        DiffLine {
            kind: 1,
            old_no: "".into(),
            new_no: "12".into(),
            text: "added too".into(),
            ..Default::default()
        },
    ];
    let body = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let file = DiffFile {
        path: "src/snapshot.rs".into(),
        added: 2,
        removed: 1,
        body: body.clone().into(),
        lines: ModelRc::new(VecModel::from(lines)),
        collapsed: false,
        ..Default::default()
    };
    assert_eq!(
        diff_reference(Some(&file), 0, 0),
        "src/snapshot.rs:10-12 (uncommitted changes)",
        "whole-file references cover the displayed snapshot"
    );
    let start = body.find("added").expect("first added line");
    let end = body.find("added too").expect("second added line") + "added too".len();
    assert_eq!(
        diff_reference(Some(&file), start as i32, end as i32),
        "src/snapshot.rs:11-12 (uncommitted changes)"
    );
    assert_eq!(diff_reference(None, 0, 0), "");
}

#[test]
fn truncated_diffs_are_visible_with_files_and_without_them() {
    let file = crate::git_diff::DiffFile {
        path: "src/truncated.rs".into(),
        added: 0,
        removed: 0,
        lines: Vec::new(),
        body: String::new(),
        binary: false,
        truncated: false,
    };
    let snapshot = DiffSnapshot {
        summary_only: false,
        read_at: None,
        branch: "main".into(),
        files: vec![file],
        error: None,
        truncated: true,
        loading: false,
        revision: 1,
    };
    assert_eq!(diff_status(Some(&snapshot)), "Changes truncated");
    let snapshot = DiffSnapshot {
        summary_only: false,
        truncated: false,
        ..snapshot
    };
    assert_eq!(diff_status(Some(&snapshot)), "");
    let snapshot = DiffSnapshot {
        summary_only: false,
        files: Vec::new(),
        truncated: true,
        ..snapshot
    };
    assert_eq!(diff_status(Some(&snapshot)), "Changes truncated");
}

#[cfg(unix)]
#[test]
fn service_api_publishes_desktop_controller_changes() {
    let root = std::env::temp_dir();
    std::fs::create_dir_all(&root).expect("test root");
    let dir = tempfile::Builder::new()
        .prefix("service-api-")
        .tempdir_in(root)
        .expect("temporary profile");
    let profile = crate::api::Profile::new(dir.path());
    let server = crate::api::ApiServer::start(&profile).expect("start host");
    let api: Shared<Option<crate::api::ApiServer>> = Rc::new(RefCell::new(Some(server)));
    let controller: Shared<Controller> = Rc::new(RefCell::new(Controller::production(None)));

    service_api(&api, &controller);
    let baseline = api.borrow().as_ref().expect("host").event_sequence();

    let mut settings = controller.borrow().ui_settings().clone();
    settings.theme = "ember".into();
    assert!(controller.borrow_mut().set_ui_settings(settings));

    let (changed, stopped) = service_api(&api, &controller);
    assert!(!changed, "no API request changed the controller");
    assert!(!stopped);
    let published = api.borrow().as_ref().expect("host").event_sequence();
    assert_eq!(
        published,
        baseline + 1,
        "a controller-only change must publish one event"
    );
}

#[test]
fn autosave_persists_a_dirty_controller() {
    let root =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".tmp/akerflux-acp/03-live-chat");
    std::fs::create_dir_all(&root).expect("test root");
    let dir = tempfile::Builder::new()
        .prefix("autosave-")
        .tempdir_in(root)
        .expect("temporary directory");
    let store = Store::new(dir.path().join("state.json"));
    let controller: Shared<Controller> = Rc::new(RefCell::new(Controller::load(
        Some(store.clone()),
        Arc::new(agents::launch_for),
    )));
    assert!(!save_if_dirty(&controller).expect("a clean controller is not saved"));
    controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, dir.path());
    assert!(controller.borrow().dirty());
    assert!(save_if_dirty(&controller).expect("dirty controller saves"));
    assert!(!controller.borrow().dirty());
    let (state, error) = store.load_recovering();
    assert!(error.is_none(), "saved state must load cleanly: {error:?}");
    assert_eq!(state.threads.len(), 1);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranscriptEvent {
    Changed(usize),
    Added(usize, usize),
    Removed(usize, usize),
    Reset,
}

struct TranscriptRecorder(Rc<RefCell<Vec<TranscriptEvent>>>);

impl slint::private_unstable_api::re_exports::ModelChangeListener for TranscriptRecorder {
    fn row_changed(self: std::pin::Pin<&Self>, row: usize) {
        self.0.borrow_mut().push(TranscriptEvent::Changed(row));
    }

    fn row_added(self: std::pin::Pin<&Self>, index: usize, count: usize) {
        self.0
            .borrow_mut()
            .push(TranscriptEvent::Added(index, count));
    }

    fn row_removed(self: std::pin::Pin<&Self>, index: usize, count: usize) {
        self.0
            .borrow_mut()
            .push(TranscriptEvent::Removed(index, count));
    }

    fn reset(self: std::pin::Pin<&Self>) {
        self.0.borrow_mut().push(TranscriptEvent::Reset);
    }
}

fn transcript_controller() -> Shared<Controller> {
    let launch: crate::app::LaunchProvider =
        Arc::new(|_| Err(crate::agents::LaunchError::Disabled));
    Rc::new(RefCell::new(Controller::load(None, launch)))
}

fn transcript_message(id: u64, kind: MessageKind, text: impl Into<String>) -> Message {
    Message::new(MessageId::new(id), None, kind, text.into())
}

fn record_transcript(
    model: &TranscriptModel,
) -> (
    Rc<RefCell<Vec<TranscriptEvent>>>,
    slint::private_unstable_api::re_exports::ModelChangeListenerBox<TranscriptRecorder>,
) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let listener = slint::private_unstable_api::re_exports::ModelChangeListenerBox::new(
        TranscriptRecorder(events.clone()),
    );
    model
        .model_tracker()
        .attach_peer(listener.as_ref().model_peer());
    (events, listener)
}

fn transcript_events(events: &Rc<RefCell<Vec<TranscriptEvent>>>) -> Vec<TranscriptEvent> {
    std::mem::take(&mut *events.borrow_mut())
}

fn transcript_workspace() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn transcript_model_emits_exact_lazy_row_changes() {
    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let model = TranscriptModel::new(&controller);
    let (events, _listener) = record_transcript(&model);

    controller.borrow_mut().test_seed_transcript(
        thread,
        vec![
            transcript_message(100, MessageKind::User, "first"),
            transcript_message(2, MessageKind::Agent, "**second**"),
        ],
    );
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);
    assert_eq!(model.row_count(), 2);
    assert_eq!(model.row_data(0).expect("first row").id, "message-100");
    assert_eq!(model.row_data(1).expect("second row").id, "message-2");

    controller.borrow_mut().test_insert_transcript(
        thread,
        2,
        vec![transcript_message(7, MessageKind::Thinking, "tail")],
    );
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Added(2, 1)]);
    assert_eq!(model.row_count(), 3);

    controller
        .borrow_mut()
        .test_edit_transcript(thread, MessageId::new(2), "**second streamed**");
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Changed(1)]);
    assert_eq!(
        model.row_data(1).expect("streamed row").text,
        "**second streamed**"
    );

    controller.borrow_mut().test_insert_transcript(
        thread,
        0,
        vec![transcript_message(999, MessageKind::Notice, "prefix")],
    );
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Added(0, 1)]);
    assert_eq!(
        model
            .iter()
            .map(|item| item.id.to_string())
            .collect::<Vec<_>>(),
        ["message-999", "message-100", "message-2", "message-7"],
        "numeric ID order must not replace transcript order"
    );

    controller.borrow_mut().test_insert_transcript(
        thread,
        2,
        vec![transcript_message(4, MessageKind::Plan, "middle")],
    );
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Added(2, 1)]);
    assert_eq!(
        model
            .iter()
            .map(|item| item.id.to_string())
            .collect::<Vec<_>>(),
        [
            "message-999",
            "message-100",
            "message-4",
            "message-2",
            "message-7"
        ]
    );

    controller.borrow_mut().test_edit_transcript_kind(
        thread,
        MessageId::new(7),
        MessageKind::Compacted,
        "Context compacted.",
    );
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Changed(4)]);
    assert_eq!(
        model.row_data(4).expect("compaction row").kind,
        ItemKind::Compacted
    );
}

#[test]
fn the_transcript_hides_outbound_echoes_for_chats_of_the_same_rank() {
    let controller = transcript_controller();
    let mut state = controller.borrow_mut();
    state.upsert_agent_setting(crate::store::AgentSetting {
        id: AgentId::OpenCode.as_str().into_owned(),
        command: AgentId::OpenCode.adapter().into(),
        enabled: true,
        ..Default::default()
    });
    let workspace = transcript_workspace();
    let sender = state.create_thread(AgentId::OpenCode, workspace.clone());
    let receiver = state.create_thread(AgentId::OpenCode, workspace);
    let child = state.create_subagent(sender, AgentId::OpenCode, "Child", None, None).unwrap();
    let sibling = state.create_subagent(sender, AgentId::OpenCode, "Sibling", None, None).unwrap();

    let receipt = |id, recipient_thread| {
        let mut message = transcript_message(id, MessageKind::User, "Sent payload");
        message.host = true;
        message.origin = Some(MessageOrigin::Host);
        message.peer = Some(PeerMessage {
            id: format!("peer-{id}"),
            direction: PeerDirection::Outgoing,
            recipient_thread,
            status: PeerStatus::Delivered,
            turn: None,
            reason: None,
        });
        message
    };
    let mut deleted_recipient = receipt(3, ThreadId::new(999_999));
    deleted_recipient.peer_receipt_same_rank = Some(true);
    let mut incoming = transcript_message(5, MessageKind::User, "Received payload");
    incoming.peer = Some(PeerMessage {
        direction: PeerDirection::Incoming,
        ..receipt(5, sender).peer.clone().unwrap()
    });
    incoming.origin = Some(MessageOrigin::Agent {
        thread: receiver,
        title: "Peer".into(),
        role: None,
        agent: "opencode".into(),
    });
    state.test_seed_transcript(sender, vec![
        transcript_message(1, MessageKind::Agent, "Sender reply"),
        receipt(2, receiver),
        deleted_recipient,
        receipt(4, child),
        incoming,
    ]);
    state.test_seed_transcript(child, vec![receipt(6, sibling), receipt(7, sender)]);
    drop(state);

    let model = TranscriptModel::new(&controller);
    let shown = |thread| {
        model.reconcile(&controller.borrow(), Some(thread));
        model.iter().map(|item| (item.id.to_string(), item.kind)).collect::<Vec<_>>()
    };
    assert_eq!(shown(sender), [
        ("message-1".to_owned(), ItemKind::Agent),
        ("message-4".to_owned(), ItemKind::Notice),
        ("message-5".to_owned(), ItemKind::Peer),
    ]);
    assert_eq!(shown(child), [("message-7".to_owned(), ItemKind::Notice)]);
}

#[test]
fn host_prompts_stay_out_of_the_transcript_and_the_running_queue() {
    i_slint_backend_testing::init_no_event_loop();
    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let host = |id| {
        let mut message = transcript_message(id, MessageKind::User, "[Akerflux] Subagent update:");
        message.host = true;
        message.origin = Some(MessageOrigin::Host);
        message
    };
    let mut receipt = host(4);
    receipt.peer = Some(PeerMessage {
        id: "peer-1".into(),
        direction: PeerDirection::Outgoing,
        recipient_thread: ThreadId::new(14),
        status: PeerStatus::Queued,
        turn: None,
        reason: None,
    });
    controller.borrow_mut().test_seed_transcript(thread, vec![host(1)]);
    controller.borrow_mut().select(thread);
    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    let shown = || ui.get_items().iter().map(|item| item.id.to_string()).collect::<Vec<_>>();
    assert!(shown().is_empty());
    assert!(ui.get_reply_pending());

    controller.borrow_mut().test_insert_transcript(
        thread,
        1,
        vec![
            transcript_message(2, MessageKind::Agent, "First reply"),
            host(3),
            receipt,
            transcript_message(5, MessageKind::Agent, "Second reply"),
        ],
    );
    bridge.refresh(&ui);
    assert_eq!(shown(), ["message-2", "message-4", "message-5"]);
    assert!(!ui.get_reply_pending());

    controller.borrow_mut().test_mark_running(thread);
    controller.borrow_mut().test_queue_host_prompt(thread, "[Akerflux] Subagent update:");
    for text in ["typed", "typed later"] {
        assert!(controller.borrow_mut().send(thread, text));
    }
    let queue = || ui.get_queue().iter().map(|row| row.text.to_string()).collect::<Vec<_>>();
    bridge.refresh(&ui);
    assert_eq!(queue(), ["typed", "typed later"]);
    ui.invoke_queue_cancel(0);
    assert_eq!(queue(), ["typed later"], "a row acts on its own entry");
    let entries = |controller: &Controller| {
        controller.thread(thread).unwrap().queue.iter().map(|entry| entry.host).collect::<Vec<_>>()
    };
    assert_eq!(entries(&controller.borrow()), [true, false]);

    controller.borrow_mut().test_pause_queue(thread);
    bridge.refresh(&ui);
    assert_eq!(queue(), ["[Akerflux] Subagent update:", "typed later"]);
}

#[test]
fn agent_messages_have_a_frame_around_their_text() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_threads(ModelRc::new(VecModel::from(vec![sidebar_thread(
        "thread-1", "Chat", false, "idle",
    )])));
    ui.set_current_thread(0);
    ui.set_items(ModelRc::new(VecModel::from(vec![
        chat_item(&transcript_message(1, MessageKind::Agent, "A reply.")),
        chat_item(&transcript_message(2, MessageKind::Agent, "")),
    ])));
    ui.window().set_size(slint::LogicalSize::new(1200.0, 700.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(100));

    let sizes = |id: &str| {
        ElementHandle::find_by_element_id(&ui, id)
            .map(|element| (element.absolute_position(), element.size()))
            .collect::<Vec<_>>()
    };
    let (frames, bodies) = (sizes("AgentMessage::frame"), sizes("AgentMessage::body"));
    assert!((frames[0].1.height - bodies[0].1.height - 24.0).abs() <= 0.1);
    assert!((frames[0].1.width - bodies[0].1.width - 24.0).abs() <= 0.1);
    assert!((bodies[0].0.x - frames[0].0.x - 12.0).abs() <= 0.1);
    assert!(frames.get(1).is_none_or(|frame| frame.1.height == 0.0), "no frame without text");
}

#[test]
fn theme_dropdown_lists_every_saved_theme() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::PointerEventButton;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    let theme = ui.global::<Theme>();
    let names = theme.get_names().iter().map(|name| name.to_lowercase()).collect::<Vec<_>>();
    assert_eq!(names, UiSettings::THEMES);
    let groups = theme.get_groups().iter().collect::<Vec<_>>();
    assert_eq!(groups.len(), names.len());
    for (index, name) in names.iter().enumerate() {
        let settings = UiSettings { theme: name.clone(), ..Default::default() };
        assert_eq!(settings.theme_index(), index as i32);
        assert_eq!(UiSettings::theme_name(index as i32), name);
        theme.set_index(index as i32);
        assert_eq!(theme.get_dark(), groups[index] == "Dark", "{name}");
    }

    theme.set_index(0);
    ui.window().set_size(slint::LogicalSize::new(1200.0, 800.0));
    ui.show().unwrap();
    for (id, index) in [("Sidebar::settings-ta", 0), ("SettingsDialog::nav-ta", 1), ("AppearancePage::theme", 0)] {
        ElementHandle::find_by_element_id(&ui, id)
            .nth(index)
            .unwrap_or_else(|| panic!("missing {id}"))
            .mock_single_click(PointerEventButton::Left);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));
    }
    let options = ElementHandle::find_by_element_id(&ui, "Dropdown::item-ta").collect::<Vec<_>>();
    assert_eq!(options.len(), names.len());
    options[9].mock_single_click(PointerEventButton::Left);
    assert_eq!(UiSettings::theme_name(ui.global::<Theme>().get_index()), "paper");
}

#[test]
fn transcript_model_removes_replay_rows_from_high_indices() {
    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let model = TranscriptModel::new(&controller);
    let (events, _listener) = record_transcript(&model);
    let rows = |ids: &[u64]| {
        ids.iter()
            .map(|id| transcript_message(*id, MessageKind::Agent, format!("body {id}")))
            .collect::<Vec<_>>()
    };
    controller
        .borrow_mut()
        .test_seed_transcript(thread, rows(&[1, 2, 3, 4, 5]));
    model.reconcile(&controller.borrow(), Some(thread));
    transcript_events(&events);

    controller
        .borrow_mut()
        .test_seed_transcript(thread, rows(&[1, 3, 5]));
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(
        transcript_events(&events),
        [
            TranscriptEvent::Removed(3, 1),
            TranscriptEvent::Removed(1, 1)
        ]
    );
    assert_eq!(
        model
            .iter()
            .map(|item| item.id.to_string())
            .collect::<Vec<_>>(),
        ["message-1", "message-3", "message-5"]
    );
}

#[test]
fn transcript_model_resets_only_on_thread_switch() {
    let controller = transcript_controller();
    let first = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let second = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    controller
        .borrow_mut()
        .test_seed_transcript(first, vec![transcript_message(1, MessageKind::User, "one")]);
    controller.borrow_mut().test_seed_transcript(
        second,
        vec![transcript_message(2, MessageKind::User, "two")],
    );
    let model = TranscriptModel::new(&controller);
    let (events, _listener) = record_transcript(&model);

    model.reconcile(&controller.borrow(), Some(first));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);
    controller
        .borrow_mut()
        .test_edit_transcript(first, MessageId::new(1), "one updated");
    model.reconcile(&controller.borrow(), Some(first));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Changed(0)]);
    model.reconcile(&controller.borrow(), Some(first));
    assert!(transcript_events(&events).is_empty());

    model.reconcile(&controller.borrow(), Some(second));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);
    model.reconcile(&controller.borrow(), Some(first));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);

    model.reconcile(&controller.borrow(), None);
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);
    model.reconcile(&controller.borrow(), None);
    assert!(transcript_events(&events).is_empty());
}

#[test]
fn selecting_long_thread_opens_at_recent_messages_on_first_layout() {
    use i_slint_backend_testing::ElementHandle;
    use std::time::Duration;

    i_slint_backend_testing::init_no_event_loop();
    let controller = transcript_controller();
    let old = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let long = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    {
        let mut controller = controller.borrow_mut();
        controller.test_seed_transcript(
            old,
            vec![transcript_message(1, MessageKind::Notice, "Short chat.")],
        );
        let mut messages = (2..=4000)
            .map(|id| transcript_message(id, MessageKind::Agent, "**Earlier reply.**"))
            .collect::<Vec<_>>();
        messages.push(transcript_message(
            4001,
            MessageKind::Notice,
            "Latest message.\n".repeat(12),
        ));
        controller.test_seed_transcript(long, messages);
        controller.select(old);
    }

    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1200.0, 900.0));
    ui.show().unwrap();
    let rows = || ElementHandle::find_by_element_id(&ui, "TranscriptRow::transcript-row");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    assert!(rows().count() > 0);
    let transcript = bridge.view.borrow().transcript.clone();
    let before = transcript.materializations();
    let index = bridge
        .view
        .borrow()
        .ids
        .iter()
        .position(|id| *id == long)
        .unwrap() as i32;

    ui.invoke_select_thread(index);
    i_slint_backend_testing::mock_elapsed_time(Duration::ZERO);
    let viewport = ElementHandle::find_by_element_id(&ui, "ChatPane::transcript")
        .next()
        .unwrap();
    let bottom = viewport.absolute_position().y + viewport.size().height;
    let last = rows()
        .last()
        .expect("first layout contains the latest message");
    assert!(
        last.size().height > 180.0,
        "the distinctive last row is laid out"
    );
    let tail = last.absolute_position().y + last.size().height;
    assert!(
        (tail - (bottom - 22.0)).abs() <= 4.0,
        "the latest message is aligned to the bottom on the first layout: {tail} vs {bottom}"
    );
    assert!(transcript.materializations() - before < 100);
    assert_eq!(transcript.row_count(), 4000);
}

#[test]
fn rows_on_screen_stay_prepared_while_the_others_are_measured() {
    let controller = transcript_controller();
    let thread = controller.borrow_mut().create_thread(AgentId::OpenCode, transcript_workspace());
    let last = 2 * TRANSCRIPT_CACHE_LIMIT;
    let messages = (0..=last as u64)
        .map(|id| transcript_message(id + 1, MessageKind::Agent, "Reply."))
        .collect();
    controller.borrow_mut().test_seed_transcript(thread, messages);
    let model = TranscriptModel::new(&controller);
    model.reconcile(&controller.borrow(), Some(thread));
    model.visible.push(model.visible_item(last as i32));
    let shown = model.visible.row_data(0).unwrap();
    // Measuring reads every other row, from the newest back.
    for row in (0..last).rev() {
        model.row_data(row);
    }
    // A refresh must leave the delegate its models, with what they have loaded.
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(model.visible.row_data(0).unwrap(), shown);
    assert_eq!(model.cached_len(), TRANSCRIPT_CACHE_LIMIT);
}

#[test]
fn transcript_model_restores_expansion_overrides_after_cache_clear() {
    let controller = transcript_controller();
    let first = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let second = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    controller.borrow_mut().test_seed_transcript(
        first,
        vec![
            transcript_message(1, MessageKind::User, "one"),
            transcript_message(2, MessageKind::Thinking, "reasoning"),
        ],
    );
    controller.borrow_mut().test_seed_transcript(
        second,
        vec![transcript_message(3, MessageKind::User, "two")],
    );
    let model = TranscriptModel::new(&controller);
    let (events, _listener) = record_transcript(&model);
    model.reconcile(&controller.borrow(), Some(first));
    transcript_events(&events);

    assert!(model.toggle_expansion(1, "thinking", false));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Changed(1)]);
    let item = model.row_data(1).expect("thinking row");
    assert!(item.thinking_overridden);
    assert!(item.thinking_expanded);

    model.reconcile(&controller.borrow(), Some(second));
    transcript_events(&events);
    model.reconcile(&controller.borrow(), Some(first));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);
    let restored = model.row_data(1).expect("restored thinking row");
    assert!(restored.thinking_overridden);
    assert!(restored.thinking_expanded);
    assert!(!restored.tool_overridden);
}

#[test]
fn streamed_markdown_keeps_the_existing_block_model() {
    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    controller.borrow_mut().test_seed_transcript(
        thread,
        vec![transcript_message(
            1,
            MessageKind::Agent,
            "**First paragraph.**",
        )],
    );
    let model = TranscriptModel::new(&controller);
    model.reconcile(&controller.borrow(), Some(thread));
    let before = model.row_data(0).expect("first projection");

    controller.borrow_mut().test_edit_transcript(
        thread,
        MessageId::new(1),
        "**First paragraph.**\n\nSecond paragraph.\n\n## Heading",
    );
    model.reconcile(&controller.borrow(), Some(thread));
    let after = model.row_data(0).expect("updated projection");
    assert_eq!(before.blocks, after.blocks);
    assert_eq!(after.blocks.row_count(), 3);
    assert_eq!(
        after.blocks.row_data(0).unwrap().rich_text,
        styled_text("**First paragraph.**")
    );
}

#[test]
fn transcript_model_bounds_cached_items_for_large_mixed_history() {
    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let messages = (0..4000)
        .map(|index| {
            let id = index as u64 * 7 + 3;
            match index % 3 {
                0 => transcript_message(
                    id,
                    MessageKind::Agent,
                    format!("**block {index}**\n\n- wrapped content that is long enough to parse"),
                ),
                1 => transcript_message(
                    id,
                    MessageKind::Thinking,
                    format!("reasoning {index}\nwith a second line"),
                ),
                _ => {
                    let mut message =
                        transcript_message(id, MessageKind::Tool, format!("tool output {index}"));
                    message.tool = Some(crate::domain::ToolState {
                        title: format!("tool {index}"),
                        status: ToolStatus::Completed,
                        raw_input: Some(format!("{{\"index\":{index}}}")),
                        raw_output: Some(format!("raw {index}")),
                    });
                    message
                }
            }
        })
        .collect::<Vec<_>>();
    controller
        .borrow_mut()
        .test_seed_transcript(thread, messages);
    let model = TranscriptModel::new(&controller);
    let (events, _listener) = record_transcript(&model);
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(transcript_events(&events), [TranscriptEvent::Reset]);
    assert_eq!(
        controller.borrow().thread(thread).unwrap().messages.len(),
        4000
    );
    assert_eq!(model.row_count(), 4000);

    for (start, end) in [(0, 40), (1900, 1940), (3960, 4000)] {
        for row in start..end {
            let item = model.row_data(row).expect("visible row");
            assert_eq!(item.id, format!("message-{}", row as u64 * 7 + 3));
        }
        assert!(
            model.cached_len() <= TRANSCRIPT_CACHE_LIMIT,
            "materialized rows stay bounded"
        );
    }

    controller.borrow_mut().test_edit_transcript(
        thread,
        MessageId::new(1900 * 7 + 3),
        "**edited block**",
    );
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(
        transcript_events(&events),
        [TranscriptEvent::Changed(1900)],
        "an unrelated delta reports only the changed row"
    );
    let baseline = model.materializations();
    for row in 3960..4000 {
        model.row_data(row).expect("still materialized");
    }
    assert_eq!(
        model.materializations(),
        baseline,
        "cached rows are not rebuilt by unrelated updates"
    );
    assert!(
        model.cached_len() <= TRANSCRIPT_CACHE_LIMIT,
        "cache eviction keeps the working set bounded"
    );
}

#[test]
fn programmatic_text_input_selection_renders_without_focus() {
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::items::TextInput;
    use i_slint_core::window::WindowInner;
    use std::ops::ControlFlow;

    i_slint_core::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(vec![ChatItem {
        id: "message-1".into(),
        kind: ItemKind::Thinking,
        text: "\n\nselect me\nThe full reasoning is below.".into(),
        title: "Thinking".into(),
        ..Default::default()
    }])));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    let root = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
    let mut found = None;
    root.visit_descendants::<()>(|item| {
        if let Some(text) = item.downcast::<TextInput>()
            && text.as_pin_ref().text() == "select me …"
        {
            found = Some(text);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    let text = found.expect("thinking TranscriptText");
    assert!(!text.as_pin_ref().has_focus());
    let before = ui.window().take_snapshot().expect("snapshot before");
    text.as_pin_ref().anchor_position_byte_offset.set(0);
    text.as_pin_ref().cursor_position_byte_offset.set(5);
    assert_eq!(
        text.as_pin_ref().visual_representation().selection_range,
        0..5
    );
    let after = ui.window().take_snapshot().expect("snapshot after");
    assert_ne!(
        before.as_bytes(),
        after.as_bytes(),
        "the unfocused TextInput paints its programmatic selection"
    );
}

fn tool_output(details: impl Into<SharedString>) -> ModelRc<ToolContent> {
    ModelRc::from([ToolContent {
        details: details.into(),
        ..Default::default()
    }])
}

#[test]
fn tool_block_heights_follow_the_text_and_wrapping_settings() {
    let mut heights = transcript::ToolHeights::default();
    let text = SharedString::from("a block of command output");
    let mut layout = ToolLayout {
        width: 400.,
        font_size: 14.,
        spacing: 1.,
        scale: 1.,
        zoom: 1.,
    };
    heights.record(text.clone(), layout.clone(), 20.);
    assert_eq!(heights.get(&text, &layout), 20.);
    assert_eq!(heights.get(&"updated output".into(), &layout), 0.);
    layout.width = 120.;
    assert_eq!(heights.get(&text, &layout), 0.);
    heights.record(text.clone(), layout.clone(), 40.);
    assert_eq!(heights.get(&text, &layout), 40.);
    layout.spacing = 1.5;
    assert_eq!(heights.get(&text, &layout), 0.);
}

#[test]
fn copying_a_long_tool_selection_keeps_line_breaks_across_layouts() {
    use super::markdown_selection::{Endpoint, copy_selection};
    let text = "first line\n\nsecond line\n".repeat(100);
    let model = VecModel::from(vec![ChatItem {
        id: "message-1".into(),
        kind: ItemKind::Tool,
        title: "Command".into(),
        tool_content: tool_output(text.as_str()),
        ..Default::default()
    }]);
    let endpoint = |segment, offset| Endpoint {
        row: 0,
        id: "message-1".into(),
        segment,
        offset,
    };
    let options = SegmentOptions {
        tool_expanded: true,
        ..Default::default()
    };
    let parts = transcript::tool_parts(&text);
    assert!(parts.len() > 1);
    let start = endpoint(1, 0);
    let end = endpoint(parts.len(), i32::MAX);
    assert_eq!(copy_selection(&model, &start, &end, &options), text);
}

#[test]
fn model_copy_spans_user_agent_and_collapsed_tool_rows() {
    use super::markdown_selection::{Endpoint, copy_selection};
    use super::transcript::SegmentOptions;

    let model = VecModel::from(vec![
        ChatItem {
            id: "message-1".into(),
            kind: ItemKind::User,
            text: "question".into(),
            ..Default::default()
        },
        ChatItem {
            id: "message-2".into(),
            kind: ItemKind::Agent,
            text: "**Answer**".into(),
            blocks: markdown_blocks("**Answer**"),
            ..Default::default()
        },
        ChatItem {
            id: "message-3".into(),
            kind: ItemKind::Tool,
            title: "Run command".into(),
            tool_content: tool_output("first\nsecond\nthird"),
            ..Default::default()
        },
    ]);
    let anchor = Endpoint {
        row: 0,
        id: "message-1".into(),
        segment: 0,
        offset: 0,
    };
    let focus = Endpoint {
        row: 2,
        id: "message-3".into(),
        segment: 1,
        offset: i32::MAX,
    };
    let options = SegmentOptions {
        ..Default::default()
    };
    assert_eq!(
        copy_selection(&model, &anchor, &focus, &options),
        "question\nAnswer\nRun command"
    );

    let expanded = SegmentOptions {
        tool_expanded: true,
        ..Default::default()
    };
    assert_eq!(
        copy_selection(&model, &anchor, &focus, &expanded),
        "question\nAnswer\nRun command\nfirst\nsecond\nthird"
    );
}

#[test]
fn model_copy_reads_rows_that_were_never_instantiated() {
    use super::markdown_selection::{Endpoint, copy_selection};
    use super::transcript::SegmentOptions;

    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let mut tool = transcript_message(3, MessageKind::Tool, "first\nsecond\nthird");
    tool.tool = Some(crate::domain::ToolState {
        title: "Run command".into(),
        status: ToolStatus::Completed,
        raw_input: None,
        raw_output: None,
    });
    controller.borrow_mut().test_seed_transcript(
        thread,
        vec![
            transcript_message(1, MessageKind::User, "question"),
            transcript_message(2, MessageKind::Agent, "**Answer**"),
            tool,
        ],
    );
    let model = TranscriptModel::new(&controller);
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(model.materializations(), 0);

    let anchor = Endpoint {
        row: 0,
        id: "message-1".into(),
        segment: 0,
        offset: 0,
    };
    let focus = Endpoint {
        row: 2,
        id: "message-3".into(),
        segment: 1,
        offset: i32::MAX,
    };
    assert_eq!(
        copy_selection(
            &model,
            &anchor,
            &focus,
            &SegmentOptions {
                ..Default::default()
            },
        ),
        "question\nAnswer\nRun command"
    );
    assert!(model.materializations() > 0, "copy reads the backing model");
}

#[test]
fn transcript_drag_stays_within_the_starting_message() {
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::items::{PointerEventKind, StyledTextItem, TextInput};
    use i_slint_core::lengths::LogicalRect;
    use i_slint_core::platform::Clipboard;
    use i_slint_core::styled_text::get_raw_text;
    use i_slint_core::window::WindowInner;
    use std::ops::ControlFlow;

    i_slint_core::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.global::<Settings>().set_tool_expanded(true);
    ui.set_items(ModelRc::new(VecModel::from(vec![
        ChatItem {
            id: "message-1".into(),
            kind: ItemKind::User,
            text: "alpha".into(),
            user_text: slint::StyledText::from_plain_text("alpha"),
            ..Default::default()
        },
        ChatItem {
            id: "message-2".into(),
            kind: ItemKind::Agent,
            text: "**beta**".into(),
            blocks: markdown_blocks("**beta**"),
            ..Default::default()
        },
        ChatItem {
            id: "message-3".into(),
            kind: ItemKind::Tool,
            title: "Run command".into(),
            tool_content: tool_output("gamma\ndelta"),
            ..Default::default()
        },
    ])));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1000.0, 800.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    let text_rect = |needle: &str| {
        let root = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
        let mut found: Option<LogicalRect> = None;
        root.visit_descendants::<()>(|item| {
            let matches = if let Some(input) = item.downcast::<TextInput>() {
                input.as_pin_ref().text() == needle
            } else if let Some(text) = item.downcast::<StyledTextItem>() {
                get_raw_text(&text.as_pin_ref().text()) == needle
            } else {
                false
            };
            if matches {
                let geometry = item.geometry();
                let origin = item.map_to_window(geometry.origin);
                let far = item.map_to_window(geometry.max());
                found = Some(LogicalRect::new(origin, (far - origin).to_size()));
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        found.unwrap_or_else(|| panic!("text {needle:?}"))
    };

    let start = text_rect("alpha");
    let end = text_rect("gamma\ndelta");
    let selection = ui.global::<MarkdownSelection>();
    selection.invoke_pointer(
        PointerEventKind::Down,
        slint::LogicalPosition::new(start.min_x(), start.min_y() + start.height() / 2.0),
        false,
    );
    selection.invoke_pointer(
        PointerEventKind::Move,
        slint::LogicalPosition::new(end.min_x(), end.max_y() + 2.0),
        false,
    );
    selection.invoke_pointer(
        PointerEventKind::Up,
        slint::LogicalPosition::new(end.min_x(), end.max_y() + 2.0),
        false,
    );
    selection.invoke_copy();
    let copied = WindowInner::from_pub(ui.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard)
        .expect("clipboard");
    assert_eq!(copied, "alpha");

    let user_span = selection.invoke_span("message-1".into(), 0, 0, 0);
    assert_eq!((user_span.from, user_span.to), (0, 5));
    let agent_span = selection.invoke_span("message-2".into(), 1, 0, 0);
    assert_eq!((agent_span.from, agent_span.to), (0, 0));
    let tool_header = selection.invoke_span("message-3".into(), 2, 0, 0);
    assert_eq!((tool_header.from, tool_header.to), (0, 0));

    // Dragging upwards stops at the start of the starting message.
    let tool = text_rect("gamma\ndelta");
    selection.invoke_pointer(
        PointerEventKind::Down,
        slint::LogicalPosition::new(tool.max_x() - 1.0, tool.max_y() - 2.0),
        false,
    );
    selection.invoke_pointer(
        PointerEventKind::Up,
        slint::LogicalPosition::new(start.min_x(), start.min_y() + 1.0),
        false,
    );
    selection.invoke_copy();
    let copied = WindowInner::from_pub(ui.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard)
        .expect("clipboard");
    assert!(
        copied.starts_with("Run command\n") && !copied.contains("alpha"),
        "{copied:?}"
    );
}

fn ensure_testing_backend() {
    let _ = i_slint_core::platform::set_platform(Box::new(
        i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions {
                mock_time: true,
                threading: false,
                renderer_name: Some("software".into()),
            },
        ),
    ));
}

fn clipboard_text(ui: &AppWindow) -> String {
    use i_slint_core::platform::Clipboard;
    use i_slint_core::window::WindowInner;

    WindowInner::from_pub(ui.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard)
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the isolated akerflux-test Wayland compositor"]
fn wayland_text_copy_replaces_an_image_offer() {
    use slint::winit_030::WinitWindowAccessor;

    assert_eq!(
        std::env::var("WAYLAND_DISPLAY").as_deref(),
        Ok("akerflux-test")
    );
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .unwrap();
    // The screenshot precedes the input that focuses Akerflux. KWin can
    // reject a selection with an input serial older than the screenshot.
    let mut native = arboard::Clipboard::new().unwrap();
    native
        .set_image(arboard::ImageData {
            width: 1,
            height: 1,
            bytes: vec![0, 0, 0, 255].into(),
        })
        .unwrap();
    native.get_image().unwrap();

    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    let weak = ui.as_weak();
    let passed = Rc::new(Cell::new(false));
    let checked = passed.clone();
    let copied = Cell::new(false);
    let deadline = Instant::now() + Duration::from_secs(5);
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(20), move || {
        let ui = weak.unwrap();
        if Instant::now() >= deadline {
            slint::quit_event_loop().unwrap();
            return;
        }
        if !ui.window().has_winit_window()
            || !i_slint_core::window::WindowInner::from_pub(ui.window()).active()
        {
            return;
        }
        const TEXT: &str = "copied from Akerflux";
        if !copied.replace(true) {
            assert!(draft::clipboard_files(&ui).unwrap().is_some());
            set_text_clipboard(&ui, TEXT, i_slint_core::platform::Clipboard::DefaultClipboard);
            return;
        }
        // Both Slint and the attachment reader must see the new offer.
        if clipboard_text(&ui) == TEXT
            && native.get_text().is_ok_and(|text| text == TEXT)
            && draft::clipboard_files(&ui).unwrap().is_none()
        {
            checked.set(true);
            slint::quit_event_loop().unwrap();
        }
    });
    slint::run_event_loop().unwrap();
    assert!(passed.get(), "the pasted offer should be text only");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the isolated akerflux-test Wayland compositor"]
fn wayland_diagnostics_report_keeps_only_clipboard_metadata() {
    use i_slint_backend_testing::ElementHandle;
    use i_slint_core::platform::Clipboard;
    use i_slint_core::window::WindowInner;
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use slint::winit_030::WinitWindowAccessor;

    assert_eq!(std::env::var("WAYLAND_DISPLAY").as_deref(), Ok("akerflux-test"));
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .unwrap();
    let controller = transcript_controller();
    controller.borrow_mut().create_thread(AgentId::OpenCode, transcript_workspace());
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("diagnostics");
    let destination = dir.path().join("report.txt");
    let ui = AppWindow::new().unwrap();
    let _diagnostics = super::diagnostics_ui::attach(&ui, log_dir.clone(), false);
    let bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    bridge.view.borrow_mut().paste_dir = Some(dir.path().to_owned());
    ui.window().set_size(slint::LogicalSize::new(1100., 750.));
    ui.show().unwrap();
    assert!(!log_dir.exists());
    let weak = ui.as_weak();
    let ran = Rc::new(Cell::new(false));
    let checked = ran.clone();
    let stage = Rc::new(Cell::new(0));
    let step = stage.clone();
    let large = "ЖЯю".repeat(51_200);
    let deadline = Instant::now() + Duration::from_secs(8);
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(20), move || {
        let ui = weak.unwrap();
        if Instant::now() >= deadline {
            slint::quit_event_loop().unwrap();
            return;
        }
        if !ui.window().has_winit_window() || !WindowInner::from_pub(ui.window()).active() {
            return;
        }
        let model = ui.global::<DiagnosticsModel>();
        const PRIVATE: &str = "Synthetic private clipboard: Частный текст.\n";
        if stage.get() == 0 {
            set_text_clipboard(&ui, PRIVATE, Clipboard::DefaultClipboard);
            model.invoke_toggle(true);
            assert!(model.get_enabled());
            let panic = std::panic::catch_unwind(|| panic!("Synthetic private panic message"));
            assert!(panic.is_err());
            stage.set(1);
            return;
        }
        if stage.get() == 1 {
            if clipboard_text(&ui) != PRIVATE {
                return;
            }
            ElementHandle::find_by_element_id(&ui, "ChatPane::input")
                .next()
                .unwrap()
                .mock_single_click(PointerEventButton::Left);
            stage.set(2);
            return;
        }
        let shortcut = |letter: &str| {
            let keys = [Key::Control.into(), SharedString::from(letter)];
            for text in keys.iter().cloned() {
                ui.window().dispatch_event(WindowEvent::KeyPressed { text });
            }
            for text in keys.into_iter().rev() {
                ui.window().dispatch_event(WindowEvent::KeyReleased { text });
            }
        };
        if stage.get() == 2 {
            shortcut("v");
            assert_eq!(ui.get_draft_text().as_str(), PRIVATE);
            shortcut("a");
            shortcut("v");
            assert_eq!(ui.get_draft_text().as_str(), PRIVATE);
            shortcut("a");
            shortcut("c");
            shortcut("x");
            assert!(ui.get_draft_text().is_empty());
            stage.set(3);
            return;
        }
        if stage.get() == 3 {
            set_text_clipboard(&ui, &large, Clipboard::DefaultClipboard);
            stage.set(4);
            return;
        }
        if clipboard_text(&ui) != large {
            return;
        }
        shortcut("v");
        assert_eq!(ui.get_draft_attachments().row_count(), 1);
        model.invoke_toggle(false);
        assert!(!model.get_enabled());
        crate::diagnostics::save_report(&log_dir, &destination).unwrap();
        let report = std::fs::read_to_string(&destination).unwrap();
        for expected in [
            "operation=copy handler=composer_text phase=write_attempt",
            "operation=cut handler=composer_text phase=write_attempt",
            "operation=paste handler=composer_text phase=unchanged",
            "operation=paste handler=composer_attachment kind=text",
            "phase=read bytes=307200",
            "panic source=src/ui/tests.rs",
        ] {
            assert!(report.contains(expected), "missing {expected}");
        }
        assert_eq!(report.matches("handler=composer_text phase=inserted").count(), 1);
        assert!(!report.contains(PRIVATE.trim()));
        assert!(!report.contains("Synthetic private clipboard"));
        assert!(!report.contains("Synthetic private panic message"));
        assert!(!report.contains("ЖЯю"));
        assert!(!report.contains(dir.path().to_str().unwrap()));
        checked.set(true);
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
    assert!(ran.get(), "native Wayland diagnostics stopped at stage {}", step.get());
}

fn select_mode_items() -> Vec<ChatItem> {
    vec![
        ChatItem {
            id: "message-1".into(),
            kind: ItemKind::User,
            text: "one".into(),
            ..Default::default()
        },
        ChatItem {
            id: "message-2".into(),
            kind: ItemKind::Agent,
            text: "two".into(),
            ..Default::default()
        },
        ChatItem {
            id: "message-3".into(),
            kind: ItemKind::User,
            text: "three".into(),
            ..Default::default()
        },
    ]
}

#[test]
fn select_mode_copy_chat_reads_offscreen_rows() {
    ensure_testing_backend();
    let controller = transcript_controller();
    let thread = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let messages = (1..=300)
        .map(|id| transcript_message(id, MessageKind::Agent, format!("body {id}")))
        .collect();
    controller
        .borrow_mut()
        .test_seed_transcript(thread, messages);
    let model = Rc::new(TranscriptModel::new(&controller));
    model.reconcile(&controller.borrow(), Some(thread));
    assert_eq!(model.materializations(), 0);

    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    ui.set_items(ModelRc::from(model.clone()));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_copy_chat();

    let copied = clipboard_text(&ui);
    assert!(
        copied.starts_with("**Agent:**\nbody 1\n\n**Agent:**\nbody 2"),
        "{copied:?}"
    );
    assert!(copied.ends_with("**Agent:**\nbody 300"), "{copied:?}");
    assert!(!selection.get_active());
    assert!(model.materializations() > 0, "copy reads the backing model");
}

#[test]
fn select_mode_copy_selected_uses_transcript_order_and_checks() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_toggle("message-3".into());
    selection.invoke_toggle("message-1".into());
    assert_eq!(selection.get_checked_count(), 2);
    selection.invoke_copy_selected();

    assert_eq!(clipboard_text(&ui), "**User:**\none\n\n**User:**\nthree");
    assert!(!selection.get_active());
    assert_eq!(selection.get_checked_count(), 0);
}

#[test]
fn select_mode_quote_appends_to_the_draft() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.set_draft_text("Existing".into());
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_toggle("message-1".into());
    selection.invoke_toggle("message-2".into());
    selection.invoke_quote();

    assert_eq!(
        ui.get_draft_text().as_str(),
        "Existing\n\n> **User:**\n> one\n> \n> **Agent:**\n> two\n\n"
    );
    assert!(!selection.get_active());
}

#[test]
fn select_mode_checked_state_survives_row_recreation() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_toggle("message-2".into());
    let revision = selection.get_revision();
    assert!(selection.invoke_is_selected("message-2".into(), revision));

    // The ListView rebuilds delegates after scrolling; the checked id stays.
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    let revision = selection.get_revision();
    assert!(selection.invoke_is_selected("message-2".into(), revision));
    assert!(!selection.invoke_is_selected("message-1".into(), revision));
}

#[test]
fn select_mode_cancel_clears_checked_messages() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_toggle("message-1".into());
    assert!(selection.get_active());
    assert_eq!(selection.get_checked_count(), 1);

    selection.invoke_cancel();
    assert!(!selection.get_active());
    assert_eq!(selection.get_checked_count(), 0);
    assert!(!selection.invoke_is_selected("message-1".into(), selection.get_revision()));
}

#[test]
fn select_mode_escape_cancels_from_the_select_button() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    i_slint_backend_testing::ElementHandle::find_by_element_id(&ui, "ChatPane::select-button")
        .next()
        .expect("select button")
        .mock_single_click(slint::platform::PointerEventButton::Left);
    let selection = ui.global::<TranscriptSelection>();
    assert!(selection.get_active());

    ui.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Escape.into(),
        });
    assert!(!selection.get_active());
}

#[test]
fn select_mode_switching_thread_clears_the_choice() {
    ensure_testing_backend();
    let controller = transcript_controller();
    let first = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    let second = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    controller.borrow_mut().select(first);
    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_toggle("message-1".into());
    assert!(selection.get_active());

    controller.borrow_mut().select(second);
    bridge.refresh(&ui);

    assert!(!selection.get_active());
    assert_eq!(selection.get_checked_count(), 0);
    assert!(!selection.invoke_is_selected("message-1".into(), selection.get_revision()));
}

#[test]
fn select_mode_checkbox_toggles_a_message() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(select_mode_items())));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    let checks = i_slint_backend_testing::ElementHandle::find_by_element_type_name(&ui, "Check")
        .collect::<Vec<_>>();
    assert_eq!(checks.len(), 3, "one checkbox per visible message");
    for check in &checks {
        assert_eq!(check.size().width, 18.0);
        assert_eq!(check.size().height, 18.0);
    }
    checks[1].mock_single_click(slint::platform::PointerEventButton::Left);
    assert_eq!(selection.get_checked_count(), 1);
    assert!(selection.invoke_is_selected("message-2".into(), selection.get_revision()));
}

#[test]
fn select_mode_copy_preserves_markdown_source() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(vec![
        ChatItem {
            id: "message-1".into(),
            kind: ItemKind::User,
            text: "**bold** and `code`".into(),
            ..Default::default()
        },
        ChatItem {
            id: "message-2".into(),
            kind: ItemKind::Agent,
            text: "- item\n\n[link](https://example.com)".into(),
            ..Default::default()
        },
    ])));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_copy_chat();

    assert_eq!(
        clipboard_text(&ui),
        "**User:**\n**bold** and `code`\n\n**Agent:**\n- item\n\n[link](https://example.com)"
    );
}

#[test]
fn select_mode_tool_fence_outgrows_inner_backticks() {
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_items(ModelRc::new(VecModel::from(vec![ChatItem {
        id: "message-1".into(),
        kind: ItemKind::Tool,
        title: "Run command".into(),
        tool_content: tool_output("before ``` after"),
        ..Default::default()
    }])));
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();

    let selection = ui.global::<TranscriptSelection>();
    selection.invoke_begin();
    selection.invoke_copy_chat();

    assert_eq!(
        clipboard_text(&ui),
        "**Tool:** Run command\n\n````\nbefore ``` after\n````"
    );
}

#[test]
fn collapsed_tool_details_do_not_steal_selection_from_the_next_message() {
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::items::{PointerEventKind, StyledTextItem};
    use i_slint_core::lengths::LogicalRect;
    use i_slint_core::platform::Clipboard;
    use i_slint_core::window::WindowInner;
    use std::ops::ControlFlow;

    i_slint_core::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    let reply = "first words of the reply and some more text";
    ui.set_items(ModelRc::new(VecModel::from(vec![
        ChatItem {
            id: "message-1".into(),
            kind: ItemKind::Tool,
            title: "Run command".into(),
            tool_content: tool_output(
                (1..=30)
                    .map(|line| format!("hidden output line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ..Default::default()
        },
        ChatItem {
            id: "message-2".into(),
            kind: ItemKind::Agent,
            text: reply.into(),
            blocks: markdown_blocks(reply),
            ..Default::default()
        },
    ])));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1000.0, 800.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));

    let root = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
    let mut found: Option<LogicalRect> = None;
    root.visit_descendants::<()>(|item| {
        if let Some(text) = item.downcast::<StyledTextItem>()
            && i_slint_core::styled_text::get_raw_text(&text.as_pin_ref().text()) == reply
        {
            let geometry = item.geometry();
            let origin = item.map_to_window(geometry.origin);
            let far = item.map_to_window(geometry.max());
            found = Some(LogicalRect::new(origin, (far - origin).to_size()));
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    let rect = found.expect("agent reply text");
    let y = rect.min_y() + rect.height() / 2.0;
    let selection = ui.global::<MarkdownSelection>();
    selection.invoke_pointer(
        PointerEventKind::Down,
        slint::LogicalPosition::new(rect.min_x() + 1.0, y),
        false,
    );
    selection.invoke_pointer(
        PointerEventKind::Up,
        slint::LogicalPosition::new(rect.min_x() + 80.0, y),
        false,
    );
    selection.invoke_copy();
    let copied = WindowInner::from_pub(ui.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard)
        .expect("clipboard");
    assert!(
        reply.starts_with(&copied) && !copied.is_empty(),
        "selection stays in the reply under the collapsed tool card: {copied:?}"
    );
}

fn sidebar_thread(id: &str, title: &str, subagent: bool, state: &str) -> Thread {
    Thread {
        id: id.into(),
        title: title.into(),
        agent: "OpenCode".into(),
        agent_id: "opencode".into(),
        agent_template: "OpenCode".into(),
        folder: "/home/you/projects/website".into(),
        running: matches!(state, "running" | "cancelling"),
        subagent,
        state: state.into(),
        ..Default::default()
    }
}

fn sidebar_children(rows: &[i32], count: usize) -> ModelRc<ThreadChildren> {
    let empty = || ThreadChildren {
        rows: ModelRc::new(VecModel::default()),
    };
    let mut children = vec![empty(); count];
    if let Some(parent) = children.first_mut() {
        parent.rows = ModelRc::new(VecModel::from(rows.to_vec()));
    }
    ModelRc::new(VecModel::from(children))
}

#[test]
fn selection_stays_distinct_from_hover_on_parents_and_children_in_every_theme() {
    use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
    use slint::platform::WindowEvent;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    ui.set_threads(ModelRc::from([
        sidebar_thread("parent", "Website", false, "idle"),
        sidebar_thread("child", "Navigation", true, "idle"),
    ]));
    ui.set_thread_groups(ModelRc::from([ThreadGroup {
        rows: ModelRc::from([0]),
        ..Default::default()
    }]));
    ui.set_thread_children(sidebar_children(&[1], 2));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900., 700.));
    ui.show().unwrap();
    let row = |label: &str| {
        ElementHandle::find_by_element_type_name(&ui, "ThreadRow")
            .find(|row| row.accessible_label().as_deref() == Some(label))
            .unwrap()
    };
    let rows = [row("Website"), row("Navigation")];
    let theme = ui.global::<Theme>();
    for (index, name) in UiSettings::THEMES.iter().enumerate() {
        theme.set_index(index as i32);
        for selected in 0..2 {
            ui.set_current_thread(selected as i32);
            let active = rows[selected].absolute_position();
            let hover = rows[1 - selected].absolute_position();
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(hover.x + 60., hover.y + 12.),
            });
            mock_elapsed_time(Duration::from_millis(150));
            let frame = ui.window().take_snapshot().unwrap();
            let pixel = |at: slint::LogicalPosition, x: usize| {
                frame.as_slice()[(at.y as usize + 12) * frame.width() as usize + at.x as usize + x]
            };
            let bar = pixel(active, 4);
            let accent = theme.get_accent();
            assert_eq!(
                [bar.r, bar.g, bar.b],
                [accent.red(), accent.green(), accent.blue()],
                "{name}"
            );
            assert_eq!(pixel(hover, 4), pixel(hover, 8), "{name}");
            assert_ne!(pixel(active, 8), pixel(hover, 8), "{name}");
        }
    }
}

#[test]
fn appearance_controls_both_sidebar_row_heights_and_gaps() {
    use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
    use slint::platform::PointerEventButton;
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let controller = transcript_controller();
    let _bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    ui.set_threads(ModelRc::new(VecModel::from(vec![
        sidebar_thread("parent", "Parent", false, "idle"),
        sidebar_thread("child-1", "Child one", true, "idle"),
        sidebar_thread("child-2", "Child two", true, "idle"),
        sidebar_thread("sibling", "Sibling", false, "idle"),
    ])));
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        rows: ModelRc::new(VecModel::from(vec![0, 3])),
        ..Default::default()
    }])));
    ui.set_thread_children(sidebar_children(&[1, 2], 4));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1360.0, 980.0));
    ui.show().unwrap();
    mock_elapsed_time(Duration::from_millis(100));

    let row = |label: &str| {
        ElementHandle::find_by_accessible_label(&ui, label)
            .find(|element| element.size().width > 100.0)
            .unwrap_or_else(|| panic!("no sidebar row {label}"))
    };
    let measure = || {
        let [parent, first, second, sibling] =
            ["Parent", "Child one", "Child two", "Sibling"].map(row);
        let gap = |above: &ElementHandle, below: &ElementHandle| {
            below.absolute_position().y - above.absolute_position().y - above.size().height
        };
        [
            parent.size().height,
            first.size().height,
            second.size().height,
            sibling.size().height,
            gap(&parent, &first),
            gap(&first, &second),
            gap(&second, &sibling),
        ]
    };
    assert_eq!(measure(), [54.0, 25.0, 25.0, 30.0, 3.0, 3.0, 5.0]);
    ElementHandle::find_by_element_id(&ui, "Sidebar::settings-ta")
        .next()
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    ElementHandle::find_by_element_id(&ui, "SettingsDialog::nav-ta")
        .nth(1)
        .unwrap()
        .mock_single_click(PointerEventButton::Left);
    for id in [
        "AppearancePage::chat-row-height",
        "AppearancePage::subagent-row-height",
        "AppearancePage::chat-row-gap",
        "AppearancePage::subagent-row-gap",
    ] {
        ElementHandle::find_by_element_id(&ui, id)
            .next()
            .unwrap()
            .query_descendants()
            .match_inherits("IconButton")
            .find_all()[1]
            .mock_single_click(PointerEventButton::Left);
    }
    mock_elapsed_time(Duration::from_millis(100));
    assert_eq!(measure(), [55.0, 26.0, 26.0, 31.0, 4.0, 4.0, 6.0]);
    let controller = controller.borrow();
    let settings = controller.ui_settings();
    assert_eq!(
        (
            settings.chat_row_height,
            settings.subagent_row_height,
            settings.chat_row_gap,
            settings.subagent_row_gap,
        ),
        (31, 26, 6, 4)
    );
}

#[test]
fn every_builtin_provider_draws_its_logo_in_the_chat_list() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    let providers: Vec<&str> = agents::SPECS
        .iter()
        .map(|agent| agent.id.display_name())
        .collect();
    let mut threads: Vec<Thread> = providers
        .iter()
        .map(|provider| Thread {
            agent: "Renamed connector".into(),
            agent_template: (*provider).into(),
            ..sidebar_thread(provider, "Chat", false, "idle")
        })
        .collect();
    threads.push(Thread {
        agent: "My agent".into(),
        agent_template: "Custom ACP".into(),
        ..sidebar_thread("custom", "Chat", false, "idle")
    });
    let rows: Vec<i32> = (0..threads.len() as i32).collect();
    ui.set_thread_children(sidebar_children(&[], threads.len()));
    ui.set_threads(ModelRc::new(VecModel::from(threads)));
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        rows: ModelRc::new(VecModel::from(rows)),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 700.0));
    ui.show().unwrap();

    let sidebar = ElementHandle::find_by_element_type_name(&ui, "Sidebar").next().unwrap();
    let sidebar_icons = |id: &str| sidebar.query_descendants().match_id(id).find_all();
    for theme in 0..UiSettings::THEMES.len() as i32 {
        ui.global::<Theme>().set_index(theme);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
        let frame = ui.window().take_snapshot().unwrap();
        let logos = sidebar_icons("ProviderIcon::logo");
        let labels: Vec<_> = logos.iter().filter_map(ElementHandle::accessible_label).collect();
        assert_eq!(labels, providers, "each provider has a logo, whatever its connector is called");
        for (logo, provider) in logos.iter().zip(&providers) {
            let (at, size) = (logo.absolute_position(), logo.size());
            let colors: std::collections::HashSet<_> = (at.y as u32..(at.y + size.height) as u32)
                .flat_map(|y| (at.x as u32..(at.x + size.width) as u32).map(move |x| (x, y)))
                .map(|(x, y)| frame.as_slice()[(y * frame.width() + x) as usize])
                .collect();
            assert!(colors.len() > 2, "{provider} is drawn in theme {theme}");
        }
        assert_eq!(
            sidebar_icons("ProviderIcon::letter").len(),
            1,
            "a custom connector keeps its letter"
        );
    }

    let title_x = || {
        let row = ElementHandle::find_by_element_id(&ui, "ThreadRow::provider-icon").next().unwrap();
        row.absolute_position().x + row.size().width
    };
    let mut titles = Vec::new();
    for (percent, claude, codex, letter) in [(50, 11.0, 21.0, 13.0), (70, 15.4, 29.4, 18.0), (150, 33.0, 63.0, 39.0)] {
        ui.global::<Settings>().set_provider_logo_percent(percent);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
        let width = |id: &str, label: &str| {
            sidebar_icons(id)
                .into_iter()
                .find(|item| label.is_empty() || item.accessible_label().as_deref() == Some(label))
                .unwrap()
                .size()
                .width
        };
        for (actual, expected) in [
            (width("ProviderIcon::logo", "Claude Code"), claude),
            (width("ProviderIcon::logo", "Codex"), codex),
            (width("ProviderIcon::letter", ""), letter),
        ] {
            assert!((actual - expected).abs() < 0.1, "{actual} instead of {expected} at {percent}%");
        }
        titles.push(title_x());
    }
    assert!(titles.is_sorted() && titles[0] < titles[2], "titles follow the logo column");
}

#[test]
fn chat_header_identifies_connectors_that_share_a_provider_icon() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    ui.set_threads(ModelRc::new(VecModel::from(vec![
        Thread {
            agent: "OpenCode (Work)".into(),
            ..sidebar_thread("work", "Work chat", false, "running")
        },
        Thread {
            agent: "OpenCode (Personal)".into(),
            ..sidebar_thread("personal", "Personal chat", false, "idle")
        },
    ])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1024.0, 700.0));
    ui.show().unwrap();

    let header = ElementHandle::find_by_element_id(&ui, "ChatPane::chat-header")
        .next()
        .unwrap();
    let title = header
        .query_descendants()
        .match_id("ChatPane::header-title")
        .find_first()
        .unwrap();
    for (index, connector, badges) in [(0, "OpenCode (Work)", 1), (1, "OpenCode (Personal)", 0)] {
        ui.set_current_thread(index);
        let logos = header.query_descendants().match_id("ProviderIcon::logo").find_all();
        let [logo] = logos.as_slice() else {
            panic!("expected one provider logo in the chat header");
        };
        assert_eq!(logo.accessible_label().as_deref(), Some(connector));
        assert!(logo.absolute_position().x < title.absolute_position().x);
        assert_eq!(header.query_descendants().match_inherits("Badge").find_all().len(), badges);
    }
}

#[test]
fn connector_cards_draw_provider_logos_at_a_fixed_size() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    let providers: Vec<&str> = agents::SPECS.iter().map(|agent| agent.id.display_name()).collect();
    let show = |name: &str, templates: &[&str]| {
        let configs: Vec<AgentConfig> = templates
            .iter()
            .map(|template| AgentConfig {
                name: name.into(),
                template: (*template).into(),
                enabled: true,
                ..Default::default()
            })
            .collect();
        ui.set_agent_configs(ModelRc::new(VecModel::from(configs)));
    };
    ui.set_threads(ModelRc::new(VecModel::<Thread>::default()));
    ui.set_thread_groups(ModelRc::new(VecModel::<ThreadGroup>::default()));
    ui.set_settings_page(2);
    ui.window().set_size(slint::LogicalSize::new(1360.0, 980.0));
    ui.show().unwrap();
    ElementHandle::find_by_element_id(&ui, "Sidebar::settings-ta")
        .next()
        .expect("settings shortcut")
        .mock_single_click(slint::platform::PointerEventButton::Left);

    for percent in [50, 150] {
        ui.global::<Settings>().set_provider_logo_percent(percent);
        show("Renamed connector", &providers);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
        let logos: Vec<_> = ElementHandle::find_by_element_id(&ui, "ProviderIcon::logo").collect();
        let labels: Vec<_> = logos.iter().filter_map(ElementHandle::accessible_label).collect();
        assert_eq!(labels, providers, "each card shows its provider's logo");
        let claude = logos
            .iter()
            .find(|logo| logo.accessible_label().as_deref() == Some("Claude Code"))
            .unwrap();
        assert_eq!(claude.size().width, 22.0, "cards ignore the chat list size of {percent}%");
        // On its own: the dialog has no room for one more card.
        show("My agent", &["Custom ACP"]);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
        let letters: Vec<_> = ElementHandle::find_by_element_id(&ui, "ProviderIcon::letter").collect();
        assert_eq!(letters.len(), 1, "a custom connector keeps its letter");
        assert_eq!(letters[0].size().width, 26.0);
    }
}

#[test]
fn a_subagent_question_shows_in_its_row_and_on_the_family_pill() {
    use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.on_select_thread(|_| {});
    let threads = Rc::new(VecModel::from(vec![
        Thread {
            child_questions: 1,
            ..sidebar_thread("parent", "Parent chat", false, "idle")
        },
        sidebar_thread("child-1", "Asking child", true, "waiting_for_decision"),
        sidebar_thread("child-2", "Idle child", true, "idle"),
    ]));
    ui.set_threads(ModelRc::from(threads.clone()));
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        rows: ModelRc::new(VecModel::from(vec![0])),
        ..Default::default()
    }])));
    ui.set_thread_children(sidebar_children(&[1, 2], 3));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 700.0));
    ui.show().unwrap();
    mock_elapsed_time(Duration::from_millis(100));

    let marks = || {
        ElementHandle::find_by_element_id(&ui, "ThreadRow::question-mark")
            .filter_map(|mark| mark.accessible_label())
            .collect::<Vec<_>>()
    };
    let pill = || {
        ElementHandle::find_by_element_id(&ui, "ThreadRow::subagent-pill")
            .next()
            .and_then(|pill| pill.accessible_label())
    };
    assert_eq!(marks(), ["Waiting for a decision"]);
    assert_eq!(pill().as_deref(), Some("2 subagents · 1 question"));

    threads.set_row_data(1, Thread {
        needs_approval: true,
        ..sidebar_thread("child-1", "Asking child", true, "waiting_for_decision")
    });
    threads.set_row_data(0, sidebar_thread("parent", "Parent chat", false, "idle"));
    mock_elapsed_time(Duration::from_millis(100));
    assert!(marks().is_empty(), "an approval comes first");
    assert_eq!(pill().as_deref(), Some("2 subagents"));
}

#[test]
fn sidebar_subagent_pill_reports_the_family_and_toggles_it() {
    use i_slint_backend_testing::ElementHandle;
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    // Keep the manually seeded sidebar models instead of refreshing an empty controller.
    ui.on_select_thread(|_| {});
    ui.set_threads(ModelRc::new(VecModel::from(vec![
        Thread {
            subagents_running: true,
            ..sidebar_thread("parent", "Parent chat", false, "idle")
        },
        sidebar_thread("child-1", "Child one", true, "running"),
        sidebar_thread("child-2", "Child two", true, "failed"),
    ])));
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        key: "".into(),
        title: "".into(),
        path: "".into(),
        collapsed: false,
        rows: ModelRc::new(VecModel::from(vec![0])),
    }])));
    ui.set_thread_children(sidebar_children(&[1, 2], 3));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 700.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));

    let pill = || ElementHandle::find_by_element_id(&ui, "ThreadRow::subagent-pill").next();
    let handle = pill().expect("a parent with subagents shows the family pill");
    assert_eq!(handle.accessible_label().as_deref(), Some("2 subagents"));
    assert_eq!(handle.accessible_expanded(), Some(true));
    assert!(handle.size().width > 0.0 && handle.size().height > 0.0);
    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "ThreadRow::subagent-running-dot").count(),
        1,
        "a running child adds one status dot"
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "ThreadRow::pill-chevron").count(),
        1,
        "the pill carries a chevron"
    );
    assert_eq!(
        ElementHandle::find_by_element_type_name(&ui, "CollapsedSubagents").count(),
        0,
        "the stacked-stripes hint is gone"
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Child one").count() > 0,
        "the family starts expanded"
    );

    pill()
        .expect("pill")
        .mock_single_click(slint::platform::PointerEventButton::Left);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(
        pill().expect("pill").accessible_expanded(),
        Some(false),
        "the pill collapses the family"
    );
    assert_eq!(
        ElementHandle::find_by_accessible_label(&ui, "Child one").count(),
        0
    );

    ui.set_current_thread(2);
    ElementHandle::find_by_element_type_name(&ui, "ThreadRow")
        .find(|row| row.accessible_label().as_deref() == Some("Parent chat"))
        .expect("parent row")
        .mock_single_click(slint::platform::PointerEventButton::Left);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(ui.get_current_thread(), 0, "the parent row still selects");
    assert_eq!(
        ElementHandle::find_by_accessible_label(&ui, "Child one").count(),
        0,
        "selecting the parent no longer expands the family"
    );

    pill()
        .expect("pill")
        .mock_single_click(slint::platform::PointerEventButton::Left);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(pill().expect("pill").accessible_expanded(), Some(true));
    assert!(ElementHandle::find_by_accessible_label(&ui, "Child two").count() > 0);

    ui.set_thread_children(sidebar_children(&[1], 3));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(
        pill().expect("pill").accessible_label().as_deref(),
        Some("1 subagent"),
        "the label is singular for one child"
    );
    assert_eq!(
        ElementHandle::find_by_accessible_label(&ui, "Child two").count(),
        0
    );

    ui.set_thread_children(sidebar_children(&[], 3));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert!(pill().is_none(), "a family without children has no pill");
}

#[test]
fn sidebar_rows_are_one_line_and_tooltips_carry_the_details() {
    use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
    use slint::platform::{PointerEventButton, WindowEvent};
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.on_select_thread(|_| {});
    let threads = Rc::new(VecModel::from(vec![
        sidebar_thread("parent", "Parent chat", false, "idle"),
        sidebar_thread("child-1", "Failed child", true, "failed"),
        Thread {
            stopped_by: "user".into(),
            ..sidebar_thread("child-2", "Stopped child", true, "idle")
        },
        Thread {
            needs_approval: true,
            ..sidebar_thread("waiting", "Waiting chat", false, "running")
        },
        sidebar_thread("gone", "Lost chat", false, "disconnected"),
    ]));
    ui.set_threads(ModelRc::from(threads.clone()));
    let folder = "/home/you/projects/website";
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        key: "folder:website".into(),
        title: "Website".into(),
        path: folder.into(),
        collapsed: false,
        rows: ModelRc::new(VecModel::from(vec![0, 3, 4])),
    }])));
    ui.set_thread_children(sidebar_children(&[1, 2], 5));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 700.0));
    ui.show().unwrap();
    mock_elapsed_time(Duration::from_millis(100));

    let element = |label: &str| {
        ElementHandle::find_by_accessible_label(&ui, label)
            .find(|element| element.size().width > 100.0)
            .unwrap_or_else(|| panic!("no row {label}"))
    };
    let move_to = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        mock_elapsed_time(Duration::from_millis(5));
        position
    };
    let hover = |label: &str| {
        let at = element(label).absolute_position();
        move_to(at.x + 60.0, at.y + 12.0)
    };
    // An open popup whose row is gone is still drawn, but no element search finds it.
    let popups = || {
        i_slint_core::window::WindowInner::from_pub(ui.window())
            .active_popups()
            .len()
    };
    let tooltip = || {
        ElementHandle::find_by_element_type_name(&ui, "SidebarTip")
            .flat_map(|tip| {
                tip.query_descendants().match_type_name("Text").find_all()
            })
            .filter_map(|text| text.accessible_label())
            .map(String::from)
            .collect::<Vec<_>>()
    };

    for (label, height) in [
        ("Website", 28.0),
        ("Parent chat", 30.0 + 24.0),
        ("Failed child", 25.0),
        ("Waiting chat", 30.0),
    ] {
        assert_eq!(element(label).size().height, height, "{label}");
    }
    assert_eq!(
        element("Parent chat").accessible_description().as_deref(),
        Some("Idle, OpenCode")
    );

    // Without the status line a dot is the only sign of a problem.
    assert_eq!(ElementHandle::find_by_accessible_label(&ui, "Action required").count(), 1);
    let problems: Vec<_> = ElementHandle::find_by_element_id(&ui, "ThreadRow::problem-mark")
        .filter_map(|mark| mark.accessible_label())
        .collect();
    assert_eq!(problems, ["Failed", "Disconnected"]);

    for (title, status) in [
        ("Parent chat", "Idle"),
        ("Failed child", "Failed"),
        ("Stopped child", "Stopped by user"),
        ("Waiting chat", "Needs approval"),
        ("Lost chat", "Disconnected"),
    ] {
        hover(title);
        assert_eq!(popups(), 0, "a tooltip waits before it opens");
        mock_elapsed_time(Duration::from_millis(600));
        assert_eq!(
            tooltip(),
            [title, "Status", status, "Agent", "OpenCode", "Folder", folder]
        );
    }

    // The hover buttons open next to a dot and never slide under the pointer.
    let marks = || {
        ["ThreadRow::approval-alert", "ThreadRow::problem-mark"]
            .into_iter()
            .flat_map(|id| ElementHandle::find_by_element_id(&ui, id))
            .map(|mark| mark.absolute_position())
            .collect::<Vec<_>>()
    };
    move_to(600.0, 300.0);
    let places = marks();
    assert_eq!(places.len(), 3);
    for place in &places {
        move_to(place.x + 5.0, place.y + 6.0);
        assert_eq!(marks(), places);
    }


    // The buttons of a project have their own tooltips, and the agent menu
    // opens under the import button.
    ui.set_agents(ModelRc::new(VecModel::from(vec!["Claude Code".into(), "Codex".into()])));
    let import = ElementHandle::find_by_accessible_label(&ui, "Import a session into Website").next().unwrap();
    let (at, size) = (import.absolute_position(), import.size());
    move_to(at.x + 12.0, at.y + 12.0);
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!(popups(), 1, "only the tooltip of the button");
    assert!(tooltip().is_empty());
    import.mock_single_click(PointerEventButton::Left);
    move_to(600.0, 300.0);
    mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(ElementHandle::find_by_element_id(&ui, "Sidebar::menu-ta").count(), 2);
    {
        use i_slint_core::window::{PopupWindowLocation, WindowInner};
        let window = WindowInner::from_pub(ui.window());
        let popups = window.active_popups();
        let PopupWindowLocation::ChildWindow(menu) = &popups[0].location else {
            panic!("the menu is drawn inside the window");
        };
        assert_eq!((menu.x + 210.0, menu.y), (at.x + size.width, at.y + size.height + 2.0));
    }
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: slint::LogicalPosition::new(600.0, 300.0),
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: slint::LogicalPosition::new(600.0, 300.0),
        button: PointerEventButton::Left,
    });
    assert_eq!(popups(), 0);

    hover("Website");
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!(tooltip(), ["Website", "Folder", folder]);
    move_to(600.0, 300.0);
    assert_eq!(popups(), 0);

    // A drag shows its own label instead.
    let position = hover("Lost chat");
    mock_elapsed_time(Duration::from_millis(600));
    assert!(!tooltip().is_empty());
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    let position = move_to(position.x + 9.0, position.y);
    assert!(ui.global::<ThreadDrag>().get_active());
    assert_eq!(popups(), 0, "no tooltip next to the label of a dragged chat");
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    move_to(600.0, 300.0);

    // The tooltip of a deleted chat goes with its row.
    hover("Lost chat");
    mock_elapsed_time(Duration::from_millis(600));
    assert!(!tooltip().is_empty());
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        rows: ModelRc::new(VecModel::from(vec![0, 3])),
        ..ui.get_thread_groups().row_data(0).unwrap()
    }])));
    threads.remove(4);
    mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(popups(), 0, "a removed row takes its tooltip along");

    // A long title and path wrap instead of widening the tooltip.
    threads.set_row_data(
        0,
        Thread {
            title: "A chat title that is much too long for one line of its own tooltip".into(),
            folder: format!("{folder}/{}", "long-folder-name/".repeat(6)).into(),
            ..sidebar_thread("parent", "", false, "idle")
        },
    );
    hover("A chat title that is much too long for one line of its own tooltip");
    mock_elapsed_time(Duration::from_millis(600));
    let tip = ElementHandle::find_by_element_type_name(&ui, "SidebarTip").next().unwrap();
    let window = i_slint_core::window::WindowInner::from_pub(ui.window());
    let popup = window.active_popups()[0].component.clone();
    let popup = i_slint_core::item_tree::ItemTreeRc::borrow_pin(&popup).as_ref().item_geometry(0);
    assert_eq!(tip.size().width, 360.0);
    assert_eq!((popup.size.width, popup.size.height), (360.0, tip.size().height));
    assert!(tip.size().height > 90.0, "the title and the path wrap");
}

#[test]
fn running_rows_show_pixel_indicators_with_expected_geometry() {
    use i_slint_backend_testing::ElementHandle;
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    // Keep the manually seeded sidebar models instead of refreshing an empty controller.
    ui.on_select_thread(|_| {});
    ui.global::<Settings>().on_settings_changed(|| {});
    ui.set_threads(ModelRc::new(VecModel::from(vec![
        Thread {
            running: true,
            subagents_running: true,
            ..sidebar_thread("parent", "Parent chat", false, "running")
        },
        sidebar_thread("child-1", "Child one", true, "running"),
    ])));
    ui.set_thread_groups(ModelRc::new(VecModel::from(vec![ThreadGroup {
        key: "".into(),
        title: "".into(),
        path: "".into(),
        collapsed: false,
        rows: ModelRc::new(VecModel::from(vec![0])),
    }])));
    ui.set_thread_children(sidebar_children(&[1], 2));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 700.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));

    let rows = || ElementHandle::find_by_element_type_name(&ui, "ThreadRow").collect::<Vec<_>>();
    let row = |label: &str| {
        rows()
            .into_iter()
            .find(|handle| handle.accessible_label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("row {label}"))
    };
    let dots =
        || ElementHandle::find_by_element_id(&ui, "ThreadRow::running-dot").collect::<Vec<_>>();
    let center = |handle: &ElementHandle| handle.absolute_position().y + handle.size().height / 2.0;

    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "ThreadRow::agent-spinner").count(),
        0,
        "the rotating avatar arc is gone"
    );
    assert_eq!(dots().len(), 2, "parent and running child dots");
    let pill_dot = ElementHandle::find_by_element_id(&ui, "ThreadRow::subagent-running-dot")
        .next()
        .expect("running indicator in the family pill");

    let working = ElementHandle::find_by_element_id(&ui, "ChatPane::working-activity")
        .next()
        .expect("working indicator");
    let dot_size = slint::LogicalSize::new(7.0, 7.0);
    assert_eq!(working.size(), dot_size);
    assert_eq!(pill_dot.size(), dot_size);

    let settings = ui.global::<Settings>();
    let default_heights = (
        settings.get_chat_row_height(),
        settings.get_subagent_row_height(),
    );
    for (chat_height, subagent_height) in [default_heights, (64, 64)] {
        settings.set_chat_row_height(chat_height);
        settings.set_subagent_row_height(subagent_height);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));

        for (label, main_height) in [("Parent chat", chat_height), ("Child one", subagent_height)] {
            let row = row(label);
            let top = row.absolute_position().y;
            let dot = dots()
                .into_iter()
                .find(|dot| (top..top + main_height as f32).contains(&center(dot)))
                .unwrap_or_else(|| panic!("running dot for {label}"));
            assert_eq!(dot.size(), dot_size, "{label}, {main_height}px row");
            let relative = center(&dot) - top;
            assert!(
                (relative - main_height as f32 / 2.0).abs() <= 0.5,
                "{label} dot is vertically centered: {relative}"
            );
        }
    }

    let parent = row("Parent chat");
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(
                parent.absolute_position().x + parent.size().width / 2.0,
                parent.absolute_position().y + 15.0,
            ),
        });
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    assert_eq!(dots().len(), 1, "hover actions replace the parent dot");

    ui.set_threads(ModelRc::new(VecModel::from(vec![
        sidebar_thread("parent", "Parent chat", false, "idle"),
        sidebar_thread("child-1", "Child one", true, "idle"),
    ])));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "ThreadRow::running-dot").count(),
        0
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "ThreadRow::subagent-running-dot").count(),
        0
    );
    assert_eq!(
        ElementHandle::find_by_element_id(&ui, "ChatPane::working-activity").count(),
        0,
        "idle windows have no indicator cells or reserved space"
    );
}

#[test]
fn motion_tick_stops_when_no_indicator_is_visible() {
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let controller = transcript_controller();
    let view = ViewState::new(&controller);
    let timer = Timer::default();
    let active = Cell::new(false);
    let phase = || ui.global::<Motion>().get_phase();

    sync_motion(&ui, &timer, &active, &view);
    assert!(!active.get());
    assert!(!timer.running());
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(270));
    assert_eq!(phase(), 0);

    view.threads.push(Thread {
        id: "running".into(),
        running: true,
        state: "running".into(),
        ..Default::default()
    });
    sync_motion(&ui, &timer, &active, &view);
    assert!(active.get());
    assert!(
        timer.running(),
        "the repeated 90 ms tick starts with a running row"
    );

    view.threads.set_vec(Vec::new());
    sync_motion(&ui, &timer, &active, &view);
    assert!(!active.get());
    assert!(!timer.running());
    assert_eq!(phase(), 0, "an idle window resets and stops the tick");
}

#[test]
fn scroll_to_bottom_button_follows_the_transcript_tail() {
    use i_slint_backend_testing::ElementHandle;
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, transcript_controller(), Rc::new(VecModel::default()));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Thread".into(),
        ..Default::default()
    }])));
    ui.set_items(ModelRc::new(VecModel::from(vec![ChatItem {
        id: "message-1".into(),
        kind: ItemKind::Notice,
        text: "Scrolling history\n".repeat(150).into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));

    let button = || ElementHandle::find_by_element_id(&ui, "ChatPane::scroll-bottom-button").next();
    assert!(
        button().is_none(),
        "the button hides while the transcript follows the tail"
    );

    let permissions = ui.global::<crate::ui::ChatPermissionsModel>();
    permissions.set_open(true);
    assert!(!ui.invoke_scroll_chat_wheel(700.0, 300.0, 100000.0));
    permissions.set_open(false);
    assert!(ui.invoke_scroll_chat_wheel(700.0, 300.0, 100000.0));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    let handle = button().expect("the button appears after scrolling up");
    assert_eq!(
        handle.accessible_label().as_deref(),
        Some("Scroll to bottom")
    );

    handle.mock_single_click(slint::platform::PointerEventButton::Left);
    // Let the UI process the follow state before the hide timer can elapse.
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(300));
    assert!(
        button().is_none(),
        "clicking scrolls back to the tail and hides the button"
    );
}

#[test]
fn wheel_over_script_output_scrolls_the_log_at_the_transcript_tail() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    wheel::attach(&ui);
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.set_items(ModelRc::new(VecModel::from(vec![ChatItem {
        id: "message-1".into(),
        kind: ItemKind::Notice,
        text: "Chat history\n".repeat(150).into(),
        ..Default::default()
    }])));
    let output = ui.global::<ScriptOutputModel>();
    output.set_id("test-log".into());
    output.set_latest(false);
    output.set_text("Earlier log output\n".repeat(150).into());
    ui.window().set_size(slint::LogicalSize::new(1100., 750.));
    ui.show().unwrap();
    for _ in 0..50 {
        scroll_frame();
    }

    let text = ElementHandle::find_by_element_id(&ui, "ScriptOutputPanel::log-text")
        .next()
        .unwrap();
    let position = text.absolute_position();
    assert!(ui.invoke_scroll_chat_wheel(position.x + 10., position.y + 10., -320.));
    for _ in 0..60 {
        scroll_frame();
    }
    assert!(text.absolute_position().y < position.y - 20.);
}

#[test]
fn one_long_row_does_not_distort_the_transcript_scrollbar() {
    use std::time::Duration;

    let pause = || i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let controller = transcript_controller();
    {
        let mut controller = controller.borrow_mut();
        let chat = controller.create_thread(AgentId::OpenCode, "transcript-scroll");
        let messages = (1..=60)
            .map(|id| {
                let text = if id == 50 { "output\n".repeat(400) } else { "short".into() };
                transcript_message(id, MessageKind::Notice, text)
            })
            .collect();
        controller.test_seed_transcript(chat, messages);
    }
    let _bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(900.0, 600.0));
    ui.show().unwrap();
    for _ in 0..10 {
        pause();
    }
    // Walk up through the history so that the rows are measured.
    for _ in 0..80 {
        ui.invoke_scroll_chat_wheel(500.0, 300.0, 200.0);
        pause();
    }
    let metrics = ui.global::<crate::ui::TranscriptScroll>();
    let total = metrics.get_total();
    // Sixty short rows and one of 400 lines: far less than sixty tall rows.
    assert!(total > 6000.0 && total < 16000.0, "estimated height {total}");
}

fn scroll_window(messages: Vec<Message>) -> (AppWindow, AppBridge) {
    ensure_testing_backend();
    let controller = transcript_controller();
    let chat = controller
        .borrow_mut()
        .create_thread(AgentId::OpenCode, transcript_workspace());
    controller.borrow_mut().test_seed_transcript(chat, messages);
    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller, Rc::new(VecModel::default()));
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1100., 750.));
    ui.show().unwrap();
    for _ in 0..150 {
        scroll_frame();
    }
    assert!(!ui.global::<TranscriptScroll>().get_measuring());
    (ui, bridge)
}

fn scroll_frame() {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(8));
}

#[test]
fn a_reply_that_gets_shorter_under_a_scrolled_reader_does_not_resume_following() {
    use i_slint_backend_testing::ElementHandle;
    use i_slint_core::{item_tree::ItemRc, items::SimpleText, window::WindowInner};

    let reply = |lines| "A line of the reply\n".repeat(lines);
    let mut messages: Vec<_> = (1..=40)
        .map(|id| transcript_message(id, MessageKind::Notice, "Earlier line"))
        .collect();
    messages.push(transcript_message(41, MessageKind::Notice, reply(30)));
    let (ui, bridge) = scroll_window(messages);
    let chat = bridge.view.borrow().current.unwrap();
    let frames = |count| (0..count).for_each(|_| scroll_frame());
    let write = |lines| {
        bridge
            .controller
            .borrow_mut()
            .test_edit_transcript(chat, MessageId::new(41), reply(lines));
        bridge.refresh(&ui);
    };
    // Where the reply starts on screen, by the marker of its row.
    let top = || {
        let tree = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
        let mut found = None;
        tree.visit_descendants::<()>(|item| {
            if let Some(text) = item.downcast::<SimpleText>()
                && text.as_pin_ref().text().as_str() == "akerflux-transcript-row:40:message-41"
            {
                found = Some(item.map_to_window(item.geometry().origin).y);
            }
            std::ops::ControlFlow::Continue(())
        });
        found.expect("the reply is on screen")
    };

    // Scroll up, and let the reply lose more than that while the wheel settles.
    assert!(ui.invoke_scroll_chat_wheel(500.0, 300.0, 108.0));
    frames(10);
    write(10);
    frames(40);
    let read = top();
    write(40);
    frames(40);
    assert!((top() - read).abs() <= 1.0, "moved from {read} to {}", top());

    // A scroll that reaches the end follows the reply again.
    assert!(ui.invoke_scroll_chat_wheel(500.0, 300.0, -100000.0));
    frames(40);
    let button = ElementHandle::find_by_element_id(&ui, "ChatPane::scroll-bottom-button").next();
    assert!(button.is_none());
    let end = top();
    write(50);
    frames(40);
    assert!(top() < end - 20.0, "follows the reply: {end} -> {}", top());
}

#[test]
fn long_reply_shortcuts_survive_virtualization_and_shift_held_during_paste() {
    use i_slint_backend_testing::ElementHandle;
    use i_slint_core::platform::Clipboard;
    use slint::platform::{Key, PointerEventButton, WindowEvent};

    let mut messages: Vec<_> = (1..=80)
        .map(|id| transcript_message(id, MessageKind::Notice, "Earlier line"))
        .collect();
    let paragraphs: Vec<_> = (0..100)
        .map(|i| format!("Section {i} {}end", "Пример text ".repeat(160)))
        .collect();
    let expected = paragraphs.join("\n");
    assert!(expected.len() > crate::domain::Attachment::MAX_INLINE_TEXT_BYTES);
    messages.push(transcript_message(81, MessageKind::Agent, paragraphs.join("\n\n")));
    let (ui, bridge) = scroll_window(messages);
    let profile = tempfile::tempdir_in(transcript_workspace().join(".tmp")).unwrap();
    bridge.view.borrow_mut().paste_dir = Some(profile.path().to_owned());
    let shortcut = |letter: &str| {
        let keys = [Key::Control.into(), Key::Shift.into(), SharedString::from(letter)];
        for text in keys.iter().cloned() {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text });
        }
        for text in keys.into_iter().rev() {
            ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        }
    };
    let blocks = || ElementHandle::find_by_element_type_name(&ui, "MarkdownText");
    // The delay before loading a large reply uses the system clock.
    if ui.get_transcript_loading() {
        bridge.view.borrow_mut().pending_transcript = Some(Instant::now());
        bridge.pump(&ui);
        for _ in 0..100 {
            scroll_frame();
        }
    }
    let last = blocks().last().expect("last paragraph");
    let position = last.absolute_position();
    let position = slint::LogicalPosition::new(
        position.x + 5.,
        position.y + last.size().height - 5.,
    );
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    shortcut("A");
    set_text_clipboard(&ui, "previous", Clipboard::DefaultClipboard);
    let view = ElementHandle::find_by_element_id(&ui, "ChatPane::transcript")
        .next()
        .unwrap();
    view.scroll(0., 1_000_000.);
    for _ in 0..40 {
        scroll_frame();
    }
    assert_eq!(blocks().count(), 0, "the selected reply has left the viewport");
    shortcut("C");
    let copied = clipboard_text(&ui);
    assert_eq!(copied.len(), expected.len());
    assert!(copied == expected);
    ElementHandle::find_by_element_id(&ui, "ChatPane::input")
        .next()
        .unwrap()
        .mock_single_click(button);
    shortcut("V");
    assert_eq!(ui.get_draft_attachments().row_count(), 1);
    let mut files = std::fs::read_dir(profile.path().join("pasted-text")).unwrap();
    let file = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    assert_eq!(file.extension().unwrap(), "txt");
    assert!(std::fs::read_to_string(file).unwrap() == expected);
}

fn transcript_part(ui: &AppWindow, part: &str) -> i_slint_backend_testing::ElementHandle {
    i_slint_backend_testing::ElementHandle::find_by_element_id(ui, "ChatPane::transcript")
        .next()
        .unwrap()
        .query_descendants()
        .match_id(part)
        .find_all()
        .into_iter()
        .next()
        .unwrap()
}

#[test]
fn git_changes_scroll_over_two_virtual_groups_and_clamp_after_removal() {
    use i_slint_backend_testing::ElementHandle;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1220., 670.));
    ui.set_right_visible(true);
    ui.set_right_tab(1);
    let git = ui.global::<GitPanelModel>();
    git.set_available(true);
    let files = |group| {
        ModelRc::new(VecModel::from_iter((0..1000).map(|i| GitFileRow {
            path: format!("{group}-{i}").into(),
            ..Default::default()
        })))
    };
    git.set_staged(files("staged"));
    git.set_unstaged(files("unstaged"));
    git.set_change_count(2000);
    git.set_staged_count(1000);
    ui.show().unwrap();
    scroll_frame();
    let list = ElementHandle::find_by_element_id(&ui, "GitPane::changes-list")
        .next()
        .unwrap();
    let check = |label: &str| {
        let count = ElementHandle::find_by_element_type_name(&ui, "GitFileLine").count();
        assert!((1..25).contains(&count), "mounted {count} files");
        assert!(ElementHandle::find_by_accessible_label(&ui, label).next().is_some(), "{label}");
    };
    check("staged-0");
    list.scroll(0., -100000.);
    scroll_frame();
    check("unstaged-999");
    git.set_unstaged(ModelRc::default());
    git.set_change_count(1000);
    scroll_frame();
    scroll_frame();
    check("staged-999");
    list.scroll(0., 100000.);
    scroll_frame();
    check("staged-0");
}

fn drag_transcript(ui: &AppWindow, fractions: impl Iterator<Item = f32>) {
    use slint::LogicalPosition;
    use slint::platform::{PointerEventButton, WindowEvent};

    let metrics = ui.global::<TranscriptScroll>();
    let track = transcript_part(ui, "VerticalScrollView::bar");
    let thumb = transcript_part(ui, "VerticalScrollbar::thumb");
    let grab = thumb.size().height / 2.;
    let start = thumb.absolute_position();
    let height = track.size().height;
    let range = metrics.get_total() - height;
    let button = PointerEventButton::Left;
    let mut position = LogicalPosition::new(start.x + 3., start.y + grab);
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    for fraction in fractions {
        position.y = track.absolute_position().y + grab + fraction * (height - 2. * grab);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        scroll_frame();
        let wanted = fraction * range;
        assert!(
            (metrics.get_before() - wanted).abs() < 2.,
            "at {fraction}, expected {wanted}, got {}",
            metrics.get_before()
        );
    }
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    for _ in 0..35 {
        scroll_frame();
    }
    assert!((thumb.absolute_position().y + grab - position.y).abs() <= 1.);
}

#[test]
fn command_header_stays_put_and_drag_seeks_inside_the_output() {
    use i_slint_backend_testing::ElementHandle;
    use i_slint_core::{item_tree::ItemRc, items::TextInput, window::WindowInner};
    use slint::platform::PointerEventButton;

    let mut messages: Vec<_> = (1..=90)
        .map(|id| transcript_message(id, MessageKind::Notice, "Earlier line"))
        .collect();
    let mut tool = transcript_message(91, MessageKind::Tool, "");
    tool.tool = Some(crate::domain::ToolState {
        title: "Test command".into(),
        status: ToolStatus::Completed,
        raw_input: None,
        raw_output: Some("example output\n".repeat(600)),
    });
    messages.push(tool);
    messages.push(transcript_message(92, MessageKind::Agent, "Done."));
    let (ui, _bridge) = scroll_window(messages);
    let metrics = ui.global::<TranscriptScroll>();
    let settle = || (0..35).for_each(|_| scroll_frame());
    let find = |name| ElementHandle::find_by_element_id(&ui, name).next().unwrap();
    let check_size = || {
        let height = transcript_part(&ui, "VerticalScrollView::bar").size().height;
        let thumb = transcript_part(&ui, "VerticalScrollbar::thumb").size().height;
        assert!((thumb - (height * height / metrics.get_total()).max(24.)).abs() < 1.);
    };
    check_size();
    let header = || find("ToolCall::header-ta");
    let original_y = header().absolute_position().y;
    let collapsed = metrics.get_total();
    let toggle = || {
        header().mock_single_click(PointerEventButton::Left);
        settle();
        check_size();
        assert!((header().absolute_position().y - original_y).abs() <= 1.);
    };
    toggle();
    let expanded = metrics.get_total();
    assert!(expanded > collapsed + 5000.);
    toggle();
    assert!((metrics.get_total() - collapsed).abs() <= 1.);
    toggle();
    assert!((metrics.get_total() - expanded).abs() <= 1.);

    drag_transcript(&ui, [0.01, 0.6, 0.8, 0.7].into_iter());
    assert!((metrics.get_total() - expanded).abs() <= 1.);
    let viewport = find("ChatPane::transcript");
    let middle = viewport.absolute_position().y + viewport.size().height / 2.;
    let tree = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
    let mut readable = false;
    tree.visit_descendants::<()>(|item| {
        if let Some(text) = item.downcast::<TextInput>()
            && text.as_pin_ref().text().contains("example output")
        {
            let rect = item.geometry();
            readable |= item.map_to_window(rect.origin).y <= middle
                && item.map_to_window(rect.max()).y >= middle;
        }
        std::ops::ControlFlow::Continue(())
    });
    assert!(readable, "returning to a measured block displays its text");
}

#[test]
fn continuous_thumb_drag_through_a_long_history_lands_on_the_requested_row() {
    use i_slint_backend_testing::ElementHandle;
    use i_slint_core::{item_tree::ItemRc, items::SimpleText, window::WindowInner};

    let messages = (1..=600)
        .map(|id| {
            transcript_message(
                id,
                MessageKind::Notice,
                "Earlier line\n".repeat(1 + id as usize % 5),
            )
        })
        .collect();
    let (ui, bridge) = scroll_window(messages);
    let viewport = ElementHandle::find_by_element_id(&ui, "ChatPane::transcript")
        .next()
        .unwrap();
    let height = transcript_part(&ui, "VerticalScrollView::bar").size().height;
    let range = ui.global::<TranscriptScroll>().get_total() - height;
    drag_transcript(&ui, (10..50).rev().map(|step| step as f32 / 50.));
    let (row, inner) = bridge
        .view
        .borrow()
        .transcript
        .heights
        .borrow()
        .locate(0.2 * range);
    let check_anchor = |index: usize| {
        let mut found = false;
        let marker = format!("akerflux-transcript-row:{index}:message-{}", row + 1);
        let tree = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
        tree.visit_descendants::<()>(|item| {
            if let Some(text) = item.downcast::<SimpleText>()
                && text.as_pin_ref().text().as_str() == marker
            {
                let y = item.map_to_window(item.geometry().origin).y;
                let top = viewport.absolute_position().y;
                assert!(
                    (y - top + inner).abs() < 2.,
                    "row {index}: {y} vs {top} - {inner}"
                );
                found = true;
            }
            std::ops::ControlFlow::Continue(())
        });
        assert!(found, "missing row {row}");
    };
    check_anchor(row);

    let chat = bridge.view.borrow().current.unwrap();
    bridge.controller.borrow_mut().test_insert_transcript(
        chat,
        0,
        vec![transcript_message(
            601,
            MessageKind::Notice,
            "Earlier history\n".repeat(12),
        )],
    );
    bridge.controller.borrow_mut().test_edit_transcript(
        chat,
        MessageId::new(600),
        "Streaming tail\n".repeat(100),
    );
    bridge.refresh(&ui);
    for _ in 0..35 {
        scroll_frame();
    }
    check_anchor(row + 1);
}

fn model_select_option() -> ConfigOption {
    let choice = |value: &str, label: &str, group: &str| crate::app::ConfigChoice {
        value: value.into(),
        label: label.into(),
        group: group.into(),
    };
    config_option(&crate::app::ConfigOption {
        id: "model".into(),
        label: "Model".into(),
        description: None,
        category: "model".into(),
        legacy_mode: false,
        legacy_model: false,
        control: ConfigControl::Select {
            current: "haiku-5-5".into(),
            choices: vec![
                choice("opus-5-5", "Opus 5.5", "Anthropic"),
                choice("haiku-5-5", "Haiku 5.5", "Anthropic"),
                choice("haiku-4-5", "Haiku 4.5", "Anthropic"),
                choice(
                    "deepseek/v4.1-flash-1017",
                    "DeepSeek V4.1 Flash",
                    "DeepSeek",
                ),
                choice("gpt-6-2-sol", "GPT-6.2 Sol", "OpenAI"),
            ],
        },
    })
}

/// Opens the composer model dropdown and returns the recorded
/// `config-select` calls. The bridge installs the `Logic` search handlers
/// and must stay alive.
fn open_model_select(ui: &AppWindow) -> (Rc<RefCell<Vec<(String, String)>>>, AppBridge) {
    use i_slint_backend_testing::ElementHandle;

    let bridge = AppBridge::attach(ui, transcript_controller(), Rc::new(VecModel::default()));
    let picked = Rc::new(RefCell::new(Vec::new()));
    {
        let picked = picked.clone();
        ui.on_config_select(move |id, value| {
            picked
                .borrow_mut()
                .push((id.to_string(), value.to_string()));
        });
    }
    ui.set_config_options(ModelRc::new(VecModel::from(vec![model_select_option()])));
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Test conversation".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(1280.0, 800.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));
    let trigger = ElementHandle::find_by_element_type_name(ui, "Dropdown")
        .next()
        .expect("the composer renders the model dropdown");
    trigger.mock_single_click(slint::platform::PointerEventButton::Left);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));
    assert!(picked.borrow().is_empty(), "opening must not select");
    (picked, bridge)
}

fn press_keys(ui: &AppWindow, keys: &[slint::SharedString]) {
    for key in keys {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.clone() });
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key.clone() });
    }
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50));
}

fn typed(text: &str) -> Vec<slint::SharedString> {
    text.chars().map(|c| c.to_string().into()).collect()
}

#[test]
fn attachment_arrow_moves_one_visible_page() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::PointerEventButton;
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Test conversation".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    ui.set_draft_attachments(ModelRc::new(VecModel::from(
        (0..20).map(|id| DraftAttachment {
            marker: format!("Attachment {id}").into(),
            ..Default::default()
        }).collect::<Vec<_>>(),
    )));
    ui.window().set_size(slint::LogicalSize::new(900.0, 620.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(150));
    let viewport = ElementHandle::find_by_element_id(&ui, "AttachmentStrip::attachment-view")
        .next().expect("attachment viewport");
    let first = ElementHandle::find_by_element_id(&ui, "AttachmentStrip::draft-attachment")
        .next().expect("first attachment");
    let next = ElementHandle::find_by_accessible_label(&ui, "Scroll to later attachments")
        .next().expect("next page arrow");
    let start = first.absolute_position().x;
    let width = viewport.size().width;
    next.mock_single_click(PointerEventButton::Left);
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    let moving = start - first.absolute_position().x;
    assert!(moving > 0.0 && moving < width, "The page animates through intermediate positions.");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(155));
    let moved = start - first.absolute_position().x;
    assert!((moved - width).abs() <= 2.0, "Scrolled {moved}px for a {width}px viewport.");
}

#[test]
fn attachment_strip_scrolls_to_a_new_card() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::PointerEventButton;
    use std::time::Duration;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
        id: "thread-1".into(),
        title: "Test conversation".into(),
        ..Default::default()
    }])));
    ui.set_current_thread(0);
    ui.set_right_visible(false);
    let card = |id: i32, added: i32| DraftAttachment {
        marker: format!("Attachment {id}").into(),
        added,
        ..Default::default()
    };
    let mut cards = (0..20).map(|id| card(id, 0)).collect::<Vec<_>>();
    let rows = Rc::new(VecModel::from(cards.clone()));
    ui.set_draft_attachments(ModelRc::from(rows.clone()));
    ui.window().set_size(slint::LogicalSize::new(900.0, 620.0));
    ui.show().unwrap();
    // Cards outside the viewport are not found.
    let left = |id: i32| {
        ElementHandle::find_by_accessible_label(&ui, &format!("Preview Attachment {id}"))
            .next()
            .map(|card| (card.absolute_position().x, card.size().width))
    };
    // Walking the tree creates the cards, as drawing a frame does. The steps
    // add up to more than the arrow's scroll animation.
    let settle = || {
        for _ in 0..8 {
            left(0);
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
        }
    };
    let in_view = |id: i32| {
        let view = ElementHandle::find_by_element_id(&ui, "AttachmentStrip::attachment-view")
            .next()
            .expect("attachment viewport");
        left(id).is_some_and(|(x, width)| {
            let start = x - view.absolute_position().x;
            start >= -1.0 && start + width <= view.size().width + 1.0
        })
    };
    settle();
    assert!(in_view(0), "Cards that were not just attached leave the strip at its start.");

    cards.push(card(20, 1));
    rows.set_vec(cards.clone());
    settle();
    assert!(in_view(20), "A file attached at the end of the text");
    assert!(!in_view(0));

    cards.insert(0, card(21, 2));
    rows.set_vec(cards.clone());
    settle();
    assert!(in_view(0), "A file attached before the others");

    ElementHandle::find_by_accessible_label(&ui, "Scroll to later attachments")
        .next()
        .expect("next page arrow")
        .mock_single_click(PointerEventButton::Left);
    settle();
    let shown = (0..20).find(|id| in_view(*id)).expect("a card on the next page");
    assert!(!in_view(21), "The arrow moved past the new file.");
    let place = left(shown).expect("its position").0;
    cards.pop();
    rows.set_vec(cards.clone());
    settle();
    let moved = left(shown).expect("its position").0 - place;
    assert!(moved.abs() < 1.0, "Removing a card moved the strip by {moved}px.");

    // Several files at once into an empty message: the last one shows.
    rows.set_vec(Vec::new());
    settle();
    rows.set_vec((0..20).map(|id| card(id, id + 3)).collect::<Vec<_>>());
    settle();
    assert!(in_view(19), "The last of several new files");
}

#[test]
fn clicking_a_filtered_model_selects_the_original_option() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::PointerEventButton;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let (picked, _bridge) = open_model_select(&ui);
    press_keys(&ui, &typed("anthropic haiku 4"));
    let option = ElementHandle::find_by_element_id(&ui, "Dropdown::item-ta")
        .next()
        .expect("one matching model");
    option.mock_single_click(PointerEventButton::Left);
    assert_eq!(
        picked.borrow().as_slice(),
        &[("model".into(), "haiku-4-5".into())],
    );
}

#[test]
fn model_search_selects_the_original_index_of_a_filtered_option() {
    use slint::platform::Key;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let (picked, _bridge) = open_model_select(&ui);
    // Group and label span: "anthropic haiku 4" is only the third option.
    press_keys(&ui, &typed("Anthropic haiku 4"));
    press_keys(&ui, &[Key::Return.into()]);
    assert_eq!(
        picked.borrow().as_slice(),
        [("model".to_owned(), "haiku-4-5".to_owned())]
    );
}

#[test]
fn model_search_moves_the_highlight_with_arrows() {
    use slint::platform::Key;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let (picked, _bridge) = open_model_select(&ui);
    press_keys(&ui, &typed("haiku"));
    // The highlight starts on the current Haiku 5.5; Down reaches Haiku 4.5
    // and stops at the end, Up returns, Down and Enter pick Haiku 4.5.
    press_keys(&ui, &[Key::DownArrow.into(), Key::DownArrow.into()]);
    press_keys(
        &ui,
        &[
            Key::UpArrow.into(),
            Key::DownArrow.into(),
            Key::Return.into(),
        ],
    );
    assert_eq!(
        picked.borrow().as_slice(),
        [("model".to_owned(), "haiku-4-5".to_owned())]
    );
}

#[test]
fn model_search_without_results_ignores_enter_and_escape_keeps_the_value() {
    use slint::platform::Key;

    ensure_testing_backend();
    let ui = AppWindow::new().unwrap();
    let (picked, _bridge) = open_model_select(&ui);
    press_keys(&ui, &typed("gemini"));
    press_keys(&ui, &[Key::Return.into()]);
    assert!(picked.borrow().is_empty());
    press_keys(&ui, &[Key::Escape.into()]);
    assert!(picked.borrow().is_empty());
}
#[test]
fn import_age_uses_whole_units_and_preserves_invalid_timestamps() {
    let updated = "2026-11-22T14:30:52+01:00";
    let timestamp = chrono::DateTime::parse_from_rfc3339(updated).unwrap();
    for (seconds, expected) in [
        (59, "just now"),
        (60, "1 minute ago"),
        (59 * 60, "59 minutes ago"),
        (60 * 60, "1 hour ago"),
        (23 * 3600, "23 hours ago"),
        (86400, "1 day ago"),
        (23 * 86400, "23 days ago"),
    ] {
        let now = timestamp.to_utc() + chrono::TimeDelta::seconds(seconds);
        assert_eq!(import_age(updated, now), (expected.into(), Some(timestamp)));
    }
    assert_eq!(
        import_age("unknown timestamp", timestamp.to_utc()),
        ("unknown timestamp".into(), None),
    );
}

fn desktop_action_scratch(prefix: &str) -> (tempfile::TempDir, std::path::PathBuf, Store) {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".tmp/akerflux-issue-22");
    std::fs::create_dir_all(&root).expect("create scratch root");
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(&root)
        .expect("create scratch");
    let state_dir = dir.path().join("state");
    let store = Store::new(state_dir.join("state.json"));
    (dir, state_dir, store)
}

fn break_desktop_action_store(state_dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(state_dir);
    std::fs::write(state_dir, b"not a directory").expect("break store directory");
}

fn heal_desktop_action_store(state_dir: &std::path::Path) {
    std::fs::remove_file(state_dir).expect("remove broken store marker");
    std::fs::create_dir_all(state_dir).expect("restore store directory");
}

fn desktop_action_launch() -> crate::app::LaunchProvider {
    Arc::new(|_| Err(crate::agents::LaunchError::MissingCommand))
}

fn raw_desktop_action_store(store: &Store) -> serde_json::Value {
    let bytes = std::fs::read(store.path()).expect("read saved state");
    serde_json::from_slice(&bytes).expect("parse saved state")
}

fn add_running_thread_for_desktop_test(
    state: &mut crate::store::PersistedState,
    title: &str,
    workspace: &std::path::Path,
    parent: Option<ThreadId>,
) -> (ThreadId, crate::domain::TurnTicket) {
    let id = state.ids.thread();
    let mut thread =
        crate::domain::Thread::new(id, title, workspace.to_path_buf(), AgentId::OpenCode);
    thread.agent_created = parent.is_some();
    thread.subagent = parent.map(|parent| crate::domain::Subagent {
        parent,
        model: None,
        effort: None,
        stopped_by: None,
    });
    let segment = thread.add_segment(&mut state.ids, AgentId::OpenCode);
    assert!(thread.bind_session(segment, format!("session-{}", id.get())));
    let ticket = thread
        .start_compaction(&mut state.ids, "/compact")
        .expect("running test turn")
        .ticket();
    state.threads.push(thread);
    (id, ticket)
}

fn add_idle_thread_for_desktop_test(
    state: &mut crate::store::PersistedState,
    title: &str,
    workspace: &std::path::Path,
    parent: Option<ThreadId>,
) -> ThreadId {
    let id = state.ids.thread();
    let mut thread =
        crate::domain::Thread::new(id, title, workspace.to_path_buf(), AgentId::OpenCode);
    thread.agent_created = parent.is_some();
    thread.subagent = parent.map(|parent| crate::domain::Subagent {
        parent,
        model: None,
        effort: None,
        stopped_by: None,
    });
    state.threads.push(thread);
    id
}

#[test]
fn desktop_stop_store_failure_keeps_turn_and_retry_clears_notice() {
    ensure_testing_backend();
    let (dir, state_dir, store) = desktop_action_scratch("stop-");
    let mut state = crate::store::PersistedState::empty(UiSettings::default());
    let (thread, ticket) =
        add_running_thread_for_desktop_test(&mut state, "Review release tests", dir.path(), None);
    let queued = state.ids.queue_entry();
    state
        .threads
        .iter_mut()
        .find(|row| row.id == thread)
        .expect("seeded thread")
        .queue
        .push(crate::domain::QueueEntry {
            id: queued,
            text: "queued follow-up".into(),
            screenshots: Vec::new(),
            attachments: Vec::new(),
            host: false,
            after_turn: false,
            urgent: false,
            steer: None,
            steer_error: None,
        });
    state.selection = Some(thread);
    store.save(&state).expect("seed state");
    let controller = Rc::new(RefCell::new(Controller::new(
        Some(store.clone()),
        state,
        None,
        desktop_action_launch(),
    )));
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    ui.set_startup_notice("".into());

    break_desktop_action_store(&state_dir);
    ui.invoke_stop();

    let notice = ui.get_startup_notice();
    assert!(
        notice.starts_with("Could not stop chat. "),
        "stop failure must use the chat error banner: {notice:?}"
    );
    assert!(notice.contains("could not access"), "{notice:?}");
    {
        let controller = controller.borrow();
        let thread = controller
            .thread(thread)
            .expect("failed stop keeps the chat");
        assert_eq!(thread.status, crate::domain::ThreadStatus::Running);
        assert_eq!(thread.active_ticket(), Some(ticket));
        assert_eq!(thread.queue.len(), 1);
        assert_eq!(thread.queue[0].id, queued);
        assert_eq!(thread.queue[0].text, "queued follow-up");
        assert!(thread.pending_send_now.is_none());
    }

    heal_desktop_action_store(&state_dir);
    ui.invoke_stop();

    assert_eq!(ui.get_startup_notice().as_str(), "");
    {
        let controller = controller.borrow();
        let thread = controller.thread(thread).expect("retry stops the chat");
        assert_eq!(thread.status, crate::domain::ThreadStatus::Cancelling);
        assert_eq!(thread.queue.len(), 1);
        assert_eq!(thread.pending_send_now, Some(queued));
    }
    let saved = raw_desktop_action_store(&store);
    let saved = saved["threads"]
        .as_array()
        .expect("saved threads")
        .iter()
        .find(|row| row["id"].as_u64() == Some(thread.get()))
        .expect("saved thread");
    assert_eq!(saved["status"], "cancelling");
    controller.borrow_mut().shutdown();
}

#[test]
fn desktop_stop_all_reports_failures_and_continues_through_children() {
    ensure_testing_backend();
    let (dir, state_dir, store) = desktop_action_scratch("stop-all-");
    let mut state = crate::store::PersistedState::empty(UiSettings::default());
    let (parent, parent_ticket) =
        add_running_thread_for_desktop_test(&mut state, "Parent", dir.path(), None);
    let (first, first_ticket) =
        add_running_thread_for_desktop_test(&mut state, "First child", dir.path(), Some(parent));
    let (second, second_ticket) =
        add_running_thread_for_desktop_test(&mut state, "Second child", dir.path(), Some(parent));
    let idle = add_idle_thread_for_desktop_test(&mut state, "Idle child", dir.path(), Some(parent));
    state.selection = Some(parent);
    store.save(&state).expect("seed state");
    let controller = Rc::new(RefCell::new(Controller::new(
        Some(store.clone()),
        state,
        None,
        desktop_action_launch(),
    )));
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    ui.set_startup_notice("".into());

    break_desktop_action_store(&state_dir);
    ui.invoke_stop_all();

    let notice = ui.get_startup_notice();
    assert!(
        notice.starts_with("Could not stop all chats. "),
        "Stop all failure must report through the banner: {notice:?}"
    );
    assert!(notice.contains("First child"), "{notice:?}");
    assert!(notice.contains("Second child"), "{notice:?}");
    assert!(notice.contains("could not access"), "{notice:?}");
    {
        let controller = controller.borrow();
        assert_eq!(
            controller.thread(parent).unwrap().active_ticket(),
            Some(parent_ticket)
        );
        assert_eq!(
            controller.thread(first).unwrap().status,
            crate::domain::ThreadStatus::Running
        );
        assert_eq!(
            controller.thread(first).unwrap().active_ticket(),
            Some(first_ticket)
        );
        assert_eq!(
            controller.thread(second).unwrap().status,
            crate::domain::ThreadStatus::Running
        );
        assert_eq!(
            controller.thread(second).unwrap().active_ticket(),
            Some(second_ticket)
        );
        assert_eq!(
            controller.thread(idle).unwrap().status,
            crate::domain::ThreadStatus::Idle
        );
    }

    heal_desktop_action_store(&state_dir);
    ui.invoke_stop_all();

    assert_eq!(ui.get_startup_notice().as_str(), "");
    {
        let controller = controller.borrow();
        assert_eq!(
            controller.thread(parent).unwrap().active_ticket(),
            Some(parent_ticket)
        );
        for child in [first, second] {
            let thread = controller.thread(child).expect("stopped child");
            assert_eq!(thread.status, crate::domain::ThreadStatus::Cancelling);
            assert_eq!(
                thread
                    .subagent
                    .as_ref()
                    .and_then(|subagent| subagent.stopped_by),
                Some(crate::domain::StoppedBy::User)
            );
        }
        let idle = controller.thread(idle).expect("idle child");
        assert_eq!(idle.status, crate::domain::ThreadStatus::Idle);
        assert!(
            idle.subagent
                .as_ref()
                .is_some_and(|subagent| subagent.stopped_by.is_none())
        );
    }
    let saved = raw_desktop_action_store(&store);
    for child in [first, second] {
        let saved = saved["threads"]
            .as_array()
            .expect("saved threads")
            .iter()
            .find(|row| row["id"].as_u64() == Some(child.get()))
            .expect("saved child");
        assert_eq!(saved["status"], "cancelling");
    }
    controller.borrow_mut().shutdown();
}

#[test]
fn desktop_delete_store_failure_keeps_selection_and_retry_clears_notice() {
    ensure_testing_backend();
    let (dir, state_dir, store) = desktop_action_scratch("delete-");
    let mut state = crate::store::PersistedState::empty(UiSettings::default());
    let target = add_idle_thread_for_desktop_test(&mut state, "Delete me", dir.path(), None);
    let keep = add_idle_thread_for_desktop_test(&mut state, "Keep me", dir.path(), None);
    state.selection = Some(target);
    store.save(&state).expect("seed state");
    let controller = Rc::new(RefCell::new(Controller::new(
        Some(store.clone()),
        state,
        None,
        desktop_action_launch(),
    )));
    let ui = AppWindow::new().unwrap();
    let _bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    ui.set_startup_notice("".into());

    break_desktop_action_store(&state_dir);
    ui.invoke_delete_thread(0);

    let notice = ui.get_startup_notice();
    assert!(
        notice.starts_with("Could not delete chat. "),
        "delete failure must use the chat error banner: {notice:?}"
    );
    assert!(notice.contains("could not access"), "{notice:?}");
    {
        let controller = controller.borrow();
        assert!(
            controller.thread(target).is_some(),
            "failed delete keeps the chat"
        );
        assert_eq!(controller.selection(), Some(target));
        assert_eq!(controller.threads().len(), 2);
    }
    assert_eq!(ui.get_threads().row_count(), 2);
    assert_eq!(ui.get_current_thread(), 0);

    heal_desktop_action_store(&state_dir);
    ui.invoke_delete_thread(0);

    assert_eq!(ui.get_startup_notice().as_str(), "");
    {
        let controller = controller.borrow();
        assert!(controller.thread(target).is_none());
        assert!(controller.thread(keep).is_some());
        assert_eq!(controller.selection(), Some(keep));
        assert_eq!(controller.threads().len(), 1);
    }
    assert_eq!(ui.get_threads().row_count(), 1);
    assert_eq!(
        ui.get_threads()
            .row_data(0)
            .expect("remaining row")
            .id
            .as_str(),
        keep.to_string()
    );
    let saved = store.load().expect("load saved delete");
    assert_eq!(saved.threads.len(), 1);
    assert_eq!(saved.threads[0].id, keep);
    assert_eq!(saved.selection, Some(keep));
    controller.borrow_mut().shutdown();
}

#[test]
fn a_chat_with_a_large_end_shows_the_loader_before_its_messages() {
    use i_slint_backend_testing::ElementHandle;

    i_slint_backend_testing::init_no_event_loop();
    let controller = transcript_controller();
    let [short, large] = [(); 2].map(|()| {
        controller.borrow_mut().create_thread(AgentId::OpenCode, transcript_workspace())
    });
    {
        let mut controller = controller.borrow_mut();
        controller.test_seed_transcript(
            short,
            vec![transcript_message(1, MessageKind::Agent, "Short chat.")],
        );
        controller.test_seed_transcript(
            large,
            vec![
                transcript_message(2, MessageKind::Agent, "Earlier reply."),
                transcript_message(3, MessageKind::Agent, "A long line of text.\n".repeat(4000)),
            ],
        );
        controller.select(short);
    }
    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    ui.set_right_visible(false);
    ui.show().unwrap();
    let transcript = bridge.view.borrow().transcript.clone();
    let select = |id| {
        let index = bridge.view.borrow().ids.iter().position(|row| *row == id).unwrap();
        ui.invoke_select_thread(index as i32);
        assert_eq!(ui.get_current_thread(), index as i32);
    };
    let state = || {
        let loader = ElementHandle::find_by_accessible_label(&ui, "Loading messages…").next();
        (loader.is_some(), transcript.row_count() > 0)
    };
    let due = |after| bridge.view.borrow_mut().pending_transcript = Some(Instant::now() + after);
    let (loading, loaded) = ((true, false), (false, true));
    assert_eq!(state(), loaded);

    select(large);
    assert_eq!(state(), loading);
    // A refresh before the delay ends must not lay the messages out early.
    due(Duration::from_secs(60));
    bridge.refresh(&ui);
    bridge.pump(&ui);
    assert_eq!(state(), loading);
    due(Duration::ZERO);
    bridge.pump(&ui);
    assert_eq!(state(), loaded);

    select(short);
    assert_eq!(state(), loaded, "a small chat needs no loader");
    // Leaving a chat that still loads drops the pending load.
    select(large);
    select(short);
    assert_eq!(state(), loaded);
    assert!(bridge.view.borrow().pending_transcript.is_none());
}

#[test]
fn only_text_shown_at_the_end_of_a_chat_makes_it_open_slowly() {
    let controller = transcript_controller();
    let id = controller.borrow_mut().create_thread(AgentId::OpenCode, transcript_workspace());
    let model = TranscriptModel::new(&controller);
    let options = |tool_expanded| SegmentOptions { thinking_expanded: false, tool_expanded };
    let slow = |messages, tool_expanded| {
        controller.borrow_mut().test_seed_transcript(id, messages);
        let controller = controller.borrow();
        model.opens_slowly(&controller, controller.thread(id).unwrap(), options(tool_expanded))
    };
    let large = "word ".repeat(20_000);

    let tool = || vec![transcript_message(1, MessageKind::Tool, large.clone())];
    assert!(!slow(tool(), false), "collapsed output is not laid out");
    assert!(slow(tool(), true));
    let mut covered = vec![transcript_message(1, MessageKind::Agent, large.clone())];
    covered.extend((2..60).map(|id| transcript_message(id, MessageKind::Agent, "Reply.")));
    assert!(!slow(covered, false), "newer messages fill the window");
}

#[test]
fn an_image_that_stays_decoded_does_not_make_a_chat_open_slowly_again() {
    use crate::domain::Screenshot;

    let controller = transcript_controller();
    let id = controller.borrow_mut().create_thread(AgentId::OpenCode, transcript_workspace());
    let model = TranscriptModel::new(&controller);
    let options = SegmentOptions { thinking_expanded: false, tool_expanded: false };
    let slow = || {
        let controller = controller.borrow();
        model.opens_slowly(&controller, controller.thread(id).unwrap(), options)
    };
    // Noise, so that the file stays large.
    let mut seed = 1u32;
    let noise = image::RgbaImage::from_fn(700, 700, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgba(seed.to_le_bytes())
    });
    let mut bytes = Vec::new();
    noise
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    let mut message = transcript_message(1, MessageKind::User, "Look at this.");
    message.screenshots.push(Screenshot::from_png(&bytes));
    controller.borrow_mut().test_seed_transcript(id, vec![message]);

    assert!(slow());
    model.reconcile(&controller.borrow(), Some(id));
    assert!(model.row_data(0).is_some());
    model.reconcile(&controller.borrow(), None);
    assert!(!slow());
}

#[test]
fn diff_lines_appear_before_their_colors_and_keep_them() {
    use crate::git_diff::{DiffLine as Line, LineKind};

    let line = |number, text: &str| Line {
        kind: LineKind::Added,
        old_no: None,
        new_no: Some(number),
        text: text.into(),
    };
    let file = |lines: Vec<Line>| crate::git_diff::DiffFile {
        path: "sample.rs".into(),
        added: lines.len(),
        removed: 0,
        body: lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n"),
        lines,
        binary: false,
        truncated: false,
    };
    let source = file(vec![line(1, "const NAME: &str = \"name\";")]);
    let model = VecModel::default();
    update_diff_files(&model, vec![diff_file(&source, Vec::new())]);
    let lines = model.row_data(0).unwrap().lines;
    assert_eq!(lines.row_data(0).unwrap().tokens.row_count(), 0);

    let mut job = diff_syntax::Job::start(vec![(source.clone(), lines.clone())]).unwrap();
    assert!(job.waits_for(&lines));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while job.waits_for(&lines) && std::time::Instant::now() < deadline {
        job.apply();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(lines.row_data(0).unwrap().tokens.iter().any(|token| token.kind == 2));

    update_diff_files(&model, vec![diff_file(&source, Vec::new())]);
    assert!(model.row_data(0).unwrap().lines == lines, "an unchanged file keeps its colors");
    let changed = file(vec![line(1, "const NAME: &str = \"other\";")]);
    update_diff_files(&model, vec![diff_file(&changed, Vec::new())]);
    assert!(model.row_data(0).unwrap().lines != lines);
}

#[test]
fn chats_of_one_folder_keep_the_diff_and_git_state_on_screen() {
    i_slint_backend_testing::init_no_event_loop();
    let root = transcript_workspace().join(".tmp");
    std::fs::create_dir_all(&root).unwrap();
    let directory = tempfile::tempdir_in(root).unwrap();
    let folder = directory.path().join("work");
    let elsewhere = directory.path().join("elsewhere");
    for folder in [&folder, &elsewhere] {
        std::fs::create_dir_all(folder).unwrap();
        let git = std::process::Command::new("git")
            .arg("-C").arg(folder).args(["init", "-q"]).output().unwrap();
        assert!(git.status.success());
        std::fs::write(folder.join("new.rs"), "let one = 1;\n").unwrap();
    }
    let controller = transcript_controller();
    let [other, second, first] = [&elsewhere, &folder, &folder].map(|folder| {
        controller.borrow_mut().create_thread(AgentId::OpenCode, folder)
    });
    let ui = AppWindow::new().unwrap();
    let bridge = AppBridge::attach(&ui, controller.clone(), Rc::new(VecModel::default()));
    ui.set_right_visible(true);
    let panel = ui.global::<GitPanelModel>();
    let settle = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            bridge.pump(&ui);
            if ready() { break; }
            assert!(Instant::now() < deadline, "the folder state did not load");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let select = |id| {
        let index = bridge.view.borrow().ids.iter().position(|row| *row == id).unwrap();
        ui.invoke_select_thread(index as i32);
    };
    let revision = |id| controller.borrow().diff_snapshot(id).unwrap().revision;
    let loaded = || {
        ui.get_diff_files().row_data(0).is_some_and(|file| file.lines.row_count() > 0)
            && panel.get_diff_checked().starts_with("checked ")
    };
    ui.set_right_tab(1);
    settle(&|| panel.get_available() && !panel.get_loading());
    assert!(panel.get_checked().starts_with("checked "));
    ui.set_right_tab(2);
    settle(&loaded);
    ui.set_right_tab(1);
    settle(&|| !panel.get_loading() && !bridge.view.borrow().git.is_reading());

    let lines = ui.get_diff_files().row_data(0).unwrap().lines;
    let (diff, staged) = (revision(first), panel.get_unstaged().row_count());
    select(second);
    assert!(panel.get_available() && !panel.get_loading(), "the Git tab keeps its state");
    assert_eq!(panel.get_unstaged().row_count(), staged);
    bridge.pump(&ui);
    assert!(!panel.get_loading() && !bridge.view.borrow().git.is_reading());
    assert!(ui.get_diff_files().row_data(0).unwrap().lines == lines);
    assert!(loaded());
    assert_eq!(revision(second), diff);

    // An inactive window makes the next switch read.
    select(first);
    assert!(!controller.borrow().diff_snapshot(first).unwrap().loading);
    controller.borrow_mut().expect_outside_changes();
    select(second);
    assert_eq!(panel.get_diff_checked(), "updating…");
    settle(&|| revision(second) > diff && loaded() && !panel.get_loading());

    select(other);
    assert_eq!(ui.get_diff_files().row_count(), 0, "nothing of the old folder stays");
    assert_eq!(ui.get_diff_status(), "Loading changes…");
    assert_eq!(panel.get_diff_checked(), "");
    assert!(!panel.get_available() && panel.get_checked().is_empty());
    settle(&|| panel.get_available());
    let diff = revision(other);
    panel.invoke_action("refresh".into(), "".into());
    settle(&|| revision(other) > diff && !panel.get_loading());
    controller.borrow_mut().shutdown();
}

#[test]
fn the_diff_age_names_the_day_only_for_an_older_read() {
    use chrono::TimeZone;
    let time = |day, hour| chrono::Local.with_ymd_and_hms(2026, 12, day, hour, 5, 0).unwrap();
    let snapshot = |loading, read_at| DiffSnapshot { loading, read_at, ..Default::default() };
    let age = |snapshot: &DiffSnapshot| diff_age(Some(snapshot), time(24, 12));
    assert_eq!(age(&snapshot(false, Some(time(24, 9)))), "checked 09:05");
    assert_eq!(age(&snapshot(false, Some(time(3, 18)))), "checked Dec 3 18:05");
    assert_eq!(age(&snapshot(true, Some(time(24, 9)))), "updating…");
    assert_eq!(age(&snapshot(true, None)), "");
    assert_eq!(diff_status(Some(&snapshot(true, None))), "Loading changes…");
}

/// Answers a window's folder calls from this machine, as a server would.
struct FolderServer;

impl crate::desktop_sync::ServerCalls for FolderServer {
    fn call(&self, call: &crate::desktop_sync::Call) -> Result<serde_json::Value, String> {
        use crate::desktop_sync::Call;
        match call {
            Call::Folders { path } => {
                Ok(serde_json::to_value(crate::server_files::list_folders(path)?).unwrap())
            }
            Call::Folder { path } => Ok(serde_json::to_value(
                std::fs::canonicalize(path).ok().filter(|path| path.is_dir()),
            )
            .unwrap()),
            _ => Err("not a folder call".into()),
        }
    }
}

#[test]
fn a_window_over_ssh_chooses_a_folder_of_the_server_in_its_own_browser() {
    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("alpha/inner")).unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ui = AppWindow::new().unwrap();
    let chosen: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let protocol = Rc::new(std::cell::Cell::new(crate::desktop_sync::FOLDERS_PROTOCOL));
    folder_browser::attach_with(
        &ui,
        "laptop",
        Arc::new(FolderServer),
        {
            let protocol = protocol.clone();
            move || protocol.get()
        },
        {
            let chosen = chosen.clone();
            Rc::new(move |_: &AppWindow, purpose: &str, path: String| {
                chosen.borrow_mut().push((purpose.to_owned(), path));
            })
        },
    );
    let model = ui.global::<FolderBrowserModel>();
    let settle = || {
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(60));
            if !model.get_loading() {
                return;
            }
        }
        panic!("the folder did not load");
    };
    assert!(model.get_remote());

    // A folder that is gone starts the browser at the nearest one above it.
    model.invoke_browse("new-thread".into(), root.join("gone/away").display().to_string().into());
    assert!(model.get_open());
    settle();
    assert_eq!(model.get_path().as_str(), root.display().to_string());
    assert_eq!(model.get_folders().iter().map(|name| name.to_string()).collect::<Vec<_>>(), ["alpha"]);
    model.invoke_enter("alpha".into());
    settle();
    assert_eq!(model.get_folders().row_count(), 1);
    model.invoke_up();
    settle();
    model.invoke_enter("alpha".into());
    settle();
    model.invoke_choose();
    assert!(!model.get_open());
    assert_eq!(chosen.borrow().as_slice(), [("new-thread".to_owned(), root.join("alpha").display().to_string())]);

    // An older server cannot list folders; a typed folder still works, a
    // missing one is refused.
    protocol.set(1);
    model.invoke_browse("workspace".into(), "".into());
    assert!(model.get_error().contains("older Akerflux"), "{}", model.get_error());
    model.set_path(root.join("missing").display().to_string().into());
    model.invoke_choose();
    assert!(model.get_open() && model.get_error().contains("not a folder"));
    model.set_path(root.join("alpha/inner").display().to_string().into());
    model.invoke_choose();
    assert_eq!(chosen.borrow().last().unwrap(), &("workspace".to_owned(), root.join("alpha/inner").display().to_string()));
}

#[cfg(unix)]
#[test]
fn settings_keep_exactly_the_connections_the_user_added() {
    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    let profile = crate::api::Profile::new(dir.path());
    let ui = AppWindow::new().unwrap();
    server_window::attach(&ui, &transcript_controller(), &crate::link::Route::Local(profile.clone()), &profile);
    let model = ui.global::<ServerModel>();
    let hosts = || model.get_connections().iter().map(|row| (row.host.to_string(), row.profile.to_string())).collect::<Vec<_>>();
    assert!(hosts().is_empty(), "the list starts empty");

    model.set_editing(-1);
    model.invoke_save_connection(-1, false, " devbox ".into(), "".into(), "".into());
    model.invoke_save_connection(-1, false, "laptop".into(), "".into(), "~/work".into());
    assert_eq!(model.get_editing(), -2);
    assert_eq!(hosts(), [("devbox".into(), "".into()), ("laptop".into(), "~/work".into())]);
    model.invoke_save_connection(0, false, "devbox.lan".into(), "".into(), "".into());
    model.invoke_save_connection(-1, false, "".into(), "".into(), "".into());
    assert_eq!(hosts(), [("devbox.lan".into(), "".into()), ("laptop".into(), "~/work".into())]);
    model.invoke_remove_connection(1);
    assert_eq!(hosts(), [("devbox.lan".into(), "".into())]);

    // Another window of the profile sees the same list.
    let other = AppWindow::new().unwrap();
    server_window::attach(&other, &transcript_controller(), &crate::link::Route::Local(profile.clone()), &profile);
    let saved = other.global::<ServerModel>().get_connections();
    assert_eq!(saved.row_count(), 1);
    assert_eq!(saved.row_data(0).unwrap().host.as_str(), "devbox.lan");
}

#[cfg(unix)]
#[test]
fn a_wsl_connection_offers_the_install_and_then_says_it_runs() {
    use std::os::unix::fs::PermissionsExt;
    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    let profile = crate::api::Profile::new(dir.path());
    let home = dir.path().join("home");
    let script = |path: &std::path::Path, body: String| {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    // A stand-in for wsl.exe: `-d NAME --exec sh -c SCRIPT` runs here.
    let wsl = dir.path().join("wsl.exe");
    script(&wsl, format!("shift 3; exec env -i HOME={} PATH=/usr/bin:/bin \"$@\"", shell_words::quote(&home.display().to_string())));
    let program = home.join(".local/bin/akerflux");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    profile.ensure_dir().unwrap();
    let target = crate::link::ServerTarget {
        host: "Ubuntu".into(),
        ssh: vec![wsl.display().to_string()],
        wsl: true,
        ..Default::default()
    };
    std::fs::write(
        profile.window_settings_path().with_file_name("connections.json"),
        serde_json::to_vec(&[&target]).unwrap(),
    )
    .unwrap();

    let ui = AppWindow::new().unwrap();
    server_window::connections::attach(&ui, &profile);
    let model = ui.global::<ServerModel>();
    let row = || model.get_connections().row_data(0).unwrap();
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        model.invoke_refresh_connections();
        while !done() {
            assert!(std::time::Instant::now() < deadline, "{what}: {}", row().error);
            std::thread::sleep(std::time::Duration::from_millis(10));
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
        }
    };
    assert!(row().wsl);
    assert_eq!(row().label.as_str(), "Ubuntu (WSL)");

    wait("no Akerflux there", &|| row().missing);
    assert!(row().startup_hint.contains("No Akerflux server in Ubuntu"), "{}", row().startup_hint);
    assert_eq!(row().server_state.as_str(), "");

    // It answers its status while the file is there, which also ends the
    // process that keeps the distribution running.
    let runs = dir.path().join("runs");
    std::fs::write(&runs, "").unwrap();
    script(
        &program,
        format!(
            "case \"$*\" in *--version*) echo akerflux ;; *) [ -e {} ] && echo '{{}}' ;; esac",
            shell_words::quote(&runs.display().to_string())
        ),
    );
    wait("a running server", &|| !row().missing && row().server_state == "Running");
    assert!(row().startup_hint.contains("keeps Ubuntu running"), "{}", row().startup_hint);
    std::fs::remove_file(&runs).unwrap();
}

/// A server connection that is down until the test brings it back.
#[cfg(unix)]
struct DownLink {
    up: Rc<std::cell::Cell<bool>>,
    retried: Rc<std::cell::Cell<u32>>,
    told: Option<bool>,
}

#[cfg(unix)]
impl crate::app::RemoteLink for DownLink {
    fn command(&mut self, _: &crate::desktop_sync::Command) -> (Vec<crate::app::LinkEvent>, Result<crate::app::CommandReply, String>) {
        (Vec::new(), Err("not connected to the server".into()))
    }

    fn poll(&mut self, _: &[ThreadId]) -> Vec<crate::app::LinkEvent> {
        let up = self.up.get();
        if self.told == Some(up) {
            return Vec::new();
        }
        self.told = Some(up);
        vec![if up {
            crate::app::LinkEvent::Connected(Box::new(crate::desktop_sync::Hello {
                build: crate::build_info::BuildInfo::current(),
                protocol: crate::desktop_sync::PROTOCOL,
                oldest_window: crate::desktop_sync::OLDEST_WINDOW,
                ui: None,
                profile: "/srv/profile".into(),
                work_in_progress: 0,
                executable: None,
            }))
        } else {
            crate::app::LinkEvent::Lost("the server closed the connection".into())
        }]
    }

    fn retry_now(&mut self) {
        self.retried.set(self.retried.get() + 1);
    }
}

#[cfg(unix)]
#[test]
fn a_window_that_lost_its_server_says_what_happened_and_offers_a_way_out() {
    use std::os::unix::fs::PermissionsExt;
    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    let profile = crate::api::Profile::new(dir.path().join("window"));
    std::fs::create_dir_all(profile.dir()).unwrap();
    // An SSH that fails as one to a machine that is off.
    let ssh = dir.path().join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\necho 'ssh: connect to host laptop port 22: No route to host' >&2\nexit 255\n").unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let target = crate::link::ServerTarget { host: "laptop".into(), ssh: vec![ssh.display().to_string()], ..Default::default() };
    let (up, retried) = (Rc::new(std::cell::Cell::new(false)), Rc::new(std::cell::Cell::new(0)));
    let link = DownLink { up: up.clone(), retried: retried.clone(), told: None };
    let controller: Shared<Controller> = Rc::new(RefCell::new(Controller::remote(
        Box::new(link),
        crate::store::UiSettings::default(),
        crate::voice::VoiceSettings::default(),
        false,
        None,
    )));
    let ui = AppWindow::new().unwrap();
    server_window::attach(&ui, &controller, &crate::link::Route::Remote(target), &profile);
    let model = ui.global::<ServerModel>();
    let tick = |done: &dyn Fn() -> bool, what: &str| {
        for _ in 0..400 {
            controller.borrow_mut().poll();
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(260));
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    };

    // A window that never reached its server shows the dialog at once.
    tick(&|| model.get_lost() == "lost", "the dialog");
    assert!(model.get_remote() && model.get_label() == "laptop");
    assert_eq!(model.get_lost_reason().as_str(), "the server closed the connection");
    tick(&|| !model.get_lost_report().is_empty(), "the report");
    assert!(model.get_lost_status().contains("SSH to laptop failed"), "{}", model.get_lost_status());
    assert!(model.get_lost_not_fetched().contains("SSH to laptop failed"), "{}", model.get_lost_not_fetched());
    let report = std::fs::read_to_string(model.get_lost_report().as_str()).unwrap();
    assert!(report.contains("No route to host") && report.contains("The server's logs could not be fetched"), "{report}");
    assert!(model.get_lost_report().starts_with(profile.dir().to_str().unwrap()), "the report stays on this computer");
    model.invoke_lost_copy();
    assert!(model.get_lost_copied());

    // Start the server: over SSH, the relay starts it when the machine answers.
    model.invoke_lost_start();
    assert_eq!(model.get_lost().as_str(), "connecting");
    assert_eq!(retried.get(), 1);
    std::thread::sleep(std::time::Duration::from_millis(1600));
    tick(&|| model.get_lost() == "lost", "the failed attempt");
    tick(&|| !model.get_lost_report().is_empty(), "a new report");
    let report = std::fs::read_to_string(model.get_lost_report().as_str()).unwrap();
    assert!(report.contains("Last attempt: Start the server did not reconnect"), "{report}");

    // The server is back: the dialog closes.
    up.set(true);
    tick(&|| model.get_lost().is_empty(), "the closed dialog");
    assert!(model.get_lost_report().is_empty());
}

#[cfg(unix)]
#[test]
fn a_window_of_this_computer_marks_that_it_waits_and_closes_after_exit_akerflux() {
    ensure_testing_backend();
    let dir = tempfile::tempdir().unwrap();
    let profile = crate::api::Profile::new(dir.path().join("p"));
    std::fs::create_dir_all(profile.dir()).unwrap();
    let start = |exited: bool| {
        if exited {
            std::fs::write(profile.exit_marker_path(), "").unwrap();
        }
        let up = Rc::new(std::cell::Cell::new(false));
        let link = DownLink { up: up.clone(), retried: Rc::default(), told: None };
        let controller: Shared<Controller> = Rc::new(RefCell::new(Controller::remote(
            Box::new(link),
            crate::store::UiSettings::default(),
            crate::voice::VoiceSettings::default(),
            true,
            None,
        )));
        let ui = AppWindow::new().unwrap();
        server_window::attach(&ui, &controller, &crate::link::Route::Local(profile.clone()), &profile);
        for _ in 0..8 {
            controller.borrow_mut().poll();
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(260));
        }
        (ui, controller, up)
    };
    let waiting = profile.waiting_window_path(std::process::id());
    let (ui, controller, up) = start(false);
    let model = ui.global::<ServerModel>();
    assert_eq!(model.get_lost().as_str(), "lost");
    assert!(!model.get_remote());
    assert!(waiting.exists(), "the app icon learns that this window waits");
    up.set(true);
    for _ in 0..4 {
        controller.borrow_mut().poll();
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(260));
    }
    assert!(model.get_lost().is_empty());
    assert!(!waiting.exists());

    // After Exit Akerflux the window closes instead of asking.
    let (ui, _controller, _up) = start(true);
    assert!(ui.global::<ServerModel>().get_lost().is_empty());
    assert!(!waiting.exists());
}

/// A shown chat with a running turn and the messages left in its queue.
fn busy_window(queued: &[&str]) -> (AppWindow, AppBridge, ThreadId) {
    let (ui, bridge) = scroll_window(Vec::new());
    let thread = bridge.controller.borrow().selection().unwrap();
    bridge.controller.borrow_mut().test_mark_running(thread);
    for text in queued {
        assert!(bridge.controller.borrow_mut().send(thread, *text));
    }
    bridge.refresh(&ui);
    scroll_frame();
    (ui, bridge, thread)
}

fn click_nth(ui: &AppWindow, id: &str, index: usize) {
    i_slint_backend_testing::ElementHandle::find_by_element_id(ui, id)
        .nth(index)
        .unwrap_or_else(|| panic!("{id}"))
        .mock_single_click(slint::platform::PointerEventButton::Left);
    scroll_frame();
}

#[test]
fn header_buttons_hide_and_show_both_side_panels() {
    use i_slint_backend_testing::ElementHandle;

    let (ui, bridge, _thread) = busy_window(&[]);
    ui.window().set_size(slint::LogicalSize::new(1360.0, 800.0));
    ui.set_right_visible(true);
    scroll_frame();
    let part = |id: &str| ElementHandle::find_by_element_id(&ui, id).next().expect("element");
    let title_x = || part("ChatPane::header-title").absolute_position().x;
    let chat_width = || {
        ElementHandle::find_by_element_type_name(&ui, "ChatPane").next().unwrap().size().width
    };
    let remembered = || {
        let controller = bridge.controller.borrow();
        let settings = controller.ui_settings();
        (settings.sidebar_visible, settings.right_visible)
    };
    let (sidebar_width, right_width) = (ui.get_sidebar_width(), ui.get_right_width());
    assert!(part("ChatPane::sidebar-toggle").absolute_position().x < title_x());
    let (shown_title, shown_chat) = (title_x(), chat_width());

    click_nth(&ui, "ChatPane::sidebar-toggle", 0);
    assert_eq!(remembered(), (false, true));
    assert!(title_x() < shown_title - sidebar_width, "the header starts at the window edge");
    assert_eq!(chat_width(), shown_chat + sidebar_width + 5.0);

    click_nth(&ui, "ChatPane::panel-toggle", 0);
    assert_eq!(remembered(), (false, false));
    assert_eq!(chat_width(), 1360.0);

    click_nth(&ui, "ChatPane::panel-toggle", 0);
    click_nth(&ui, "ChatPane::sidebar-toggle", 0);
    assert_eq!(remembered(), (true, true));
    assert_eq!((title_x(), chat_width()), (shown_title, shown_chat));
    assert_eq!((ui.get_sidebar_width(), ui.get_right_width()), (sidebar_width, right_width));
}

fn shown(ui: &AppWindow) -> (bool, bool) {
    (ui.get_sidebar_visible(), ui.get_right_visible())
}

fn window_width(ui: &AppWindow) -> f32 {
    ui.window().size().to_logical(ui.window().scale_factor()).width
}

#[test]
fn the_narrowest_window_follows_the_shown_panels_and_cuts_nothing_off() {
    use i_slint_backend_testing::ElementHandle;

    let (ui, _bridge, _thread) = busy_window(&[]);
    for (left, right, narrowest) in
        [(true, true, 850.0), (true, false, 585.0), (false, true, 625.0), (false, false, 360.0)]
    {
        ui.set_sidebar_visible(left);
        ui.set_right_visible(right);
        assert_eq!(ui.get_fit_width(), narrowest);
        ui.window().set_size(slint::LogicalSize::new(narrowest, 700.0));
        scroll_frame();
        let chat = ElementHandle::find_by_element_type_name(&ui, "ChatPane").next().unwrap();
        assert_eq!(chat.size().width, 360.0, "panels {left} {right}");
        let toggle = ElementHandle::find_by_element_id(&ui, "ChatPane::panel-toggle").next().unwrap();
        let end = toggle.absolute_position().x + toggle.size().width;
        assert!(end <= chat.absolute_position().x + 360.0, "the header ends at {end}");
    }
}

#[test]
fn a_returning_panel_takes_the_chats_spare_room_before_the_window_grows() {
    let (ui, _bridge, _thread) = busy_window(&[]);
    ui.set_sidebar_visible(false);
    ui.set_right_visible(false);
    ui.window().set_size(slint::LogicalSize::new(360.0, 700.0));
    scroll_frame();
    let (sidebar, right) = (ui.get_sidebar_width(), ui.get_right_width());

    // A chat at its smallest: the window grows by the panel and its splitter.
    click_nth(&ui, "ChatPane::panel-toggle", 0);
    assert_eq!(window_width(&ui), 360.0 + right + 5.0);
    // Hiding leaves the window as it is, and the chat then has room to give.
    click_nth(&ui, "ChatPane::panel-toggle", 0);
    assert_eq!(window_width(&ui), 360.0 + right + 5.0);
    click_nth(&ui, "ChatPane::sidebar-toggle", 0);
    assert_eq!(window_width(&ui), 360.0 + right + 5.0);
    // Some room but not enough: the window grows by the rest only.
    click_nth(&ui, "ChatPane::panel-toggle", 0);
    assert_eq!(window_width(&ui), 360.0 + sidebar + 5.0 + right + 5.0);
    assert_eq!((ui.get_sidebar_width(), ui.get_right_width()), (sidebar, right));

    // Panels squeezed by a narrower window come and go without resizing it.
    ui.window().set_size(slint::LogicalSize::new(850.0, 700.0));
    scroll_frame();
    click_nth(&ui, "ChatPane::panel-toggle", 0);
    click_nth(&ui, "ChatPane::panel-toggle", 0);
    assert_eq!(window_width(&ui), 850.0);
    assert_eq!((ui.get_sidebar_width(), ui.get_right_width()), (220.0, 260.0));
}

#[test]
fn a_window_that_cannot_grow_shows_the_returning_panel_in_place_of_the_other() {
    let (ui, _bridge, _thread) = busy_window(&[]);
    ui.set_right_visible(false);
    ui.window().set_maximized(true);
    ui.window().set_size(slint::LogicalSize::new(600.0, 700.0));
    scroll_frame();
    let settle = || {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
        scroll_frame();
    };

    click_nth(&ui, "ChatPane::panel-toggle", 0);
    settle();
    assert_eq!((window_width(&ui), shown(&ui)), (600.0, (false, true)));
    click_nth(&ui, "ChatPane::sidebar-toggle", 0);
    settle();
    assert_eq!((window_width(&ui), shown(&ui)), (600.0, (true, false)));

    // With room for the three of them, both stay.
    ui.window().set_size(slint::LogicalSize::new(700.0, 700.0));
    scroll_frame();
    click_nth(&ui, "ChatPane::panel-toggle", 0);
    settle();
    assert_eq!(shown(&ui), (true, true));
}

#[test]
fn escape_cancels_what_is_open_before_it_stops_the_agent() {
    use slint::platform::Key;

    let (ui, bridge, thread) = busy_window(&["queued"]);
    let controller = bridge.controller.clone();
    let state = || controller.borrow().thread_state(thread).to_owned();
    let escape = || {
        press_keys(&ui, &[Key::Escape.into()]);
        bridge.refresh(&ui);
        scroll_frame();
    };

    click_nth(&ui, "ChatPane::input", 0);
    click_nth(&ui, "ChatPane::actions-menu-button", 0);
    escape();
    assert_eq!(state(), "running", "Esc only closes the popup");

    ui.set_settings_open(true);
    scroll_frame();
    escape();
    assert!(!ui.get_settings_open());
    assert_eq!(state(), "running", "Esc only closes the dialog");

    click_nth(&ui, "QueueRow::edit-queue-button", 0);
    assert!(!ui.get_editing_queue().is_empty());
    assert_eq!(controller.borrow().thread(thread).unwrap().held.len(), 1);
    escape();
    assert!(ui.get_editing_queue().is_empty());
    assert!(controller.borrow().thread(thread).unwrap().held.is_empty());
    assert_eq!(state(), "running", "Esc only gives up the edit");

    click_nth(&ui, "ChatPane::select-button", 0);
    escape();
    assert!(!ui.global::<TranscriptSelection>().get_active());
    assert_eq!(state(), "running", "Esc only leaves the selection");

    escape();
    assert_eq!(state(), "cancelling");
}

#[test]
fn escape_stops_the_agent_after_a_dialog_took_the_focus() {
    use slint::platform::Key;

    let (ui, bridge, thread) = busy_window(&[]);
    ui.set_settings_open(true);
    scroll_frame();
    ui.set_settings_open(false);
    // The focus comes back after the dialog is gone.
    scroll_frame();
    scroll_frame();
    press_keys(&ui, &[Key::Escape.into()]);
    assert_eq!(bridge.controller.borrow().thread_state(thread), "cancelling");
}

#[test]
fn ctrl_enter_sends_the_edited_message_with_the_queue_and_the_typed_text() {
    use slint::platform::{Key, WindowEvent};

    let (ui, bridge, thread) = busy_window(&["one", "two"]);
    let controller = bridge.controller.clone();
    let ids: Vec<_> = controller.borrow().thread(thread).unwrap().queue.iter().map(|entry| entry.id).collect();
    ui.set_draft_text("typed".into());
    click_nth(&ui, "QueueRow::edit-queue-button", 1);
    press_keys(&ui, &typed("second"));
    // The row above leaves the queue while this one is edited.
    assert!(controller.borrow_mut().remove_queue(thread, ids[0]));
    bridge.refresh(&ui);
    scroll_frame();
    press_keys(&ui, &typed(" edited"));

    ui.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
    press_keys(&ui, &[Key::Return.into()]);
    ui.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });

    let controller = controller.borrow();
    let thread = controller.thread(thread).unwrap();
    let queue: Vec<_> = thread.queue.iter().map(|entry| entry.text.as_str()).collect();
    assert_eq!(queue, ["second edited", "typed"]);
    assert_eq!(thread.send_together.len(), 2);
    assert!(thread.held.is_empty());
    assert_eq!(thread.status, crate::domain::ThreadStatus::Cancelling);
    assert!(ui.get_editing_queue().is_empty());
    assert!(ui.get_draft_text().is_empty());
}
