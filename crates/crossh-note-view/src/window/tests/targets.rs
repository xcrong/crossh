//! Note 窗口按 `DataTarget` 区分、复用与标题更新测试。

use std::sync::Arc;

use crossh_note::Note;
use crossh_session::data::{DataError, DataTarget, NoteBackend, NoteTransport};
use crossh_session::data_protocol::NoteRequestOp;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use crate::window::NoteWindow;
use crate::{open_note_window_with_backend, remote_window_title};

struct EmptyNoteTransport;

impl NoteTransport for EmptyNoteTransport {
    fn execute(&self, op: &NoteRequestOp) -> Result<Value, DataError> {
        Ok(match op {
            NoteRequestOp::Open => json!({ "recovered_from": null }),
            NoteRequestOp::List | NoteRequestOp::Search { .. } => json!([]),
            NoteRequestOp::Create { content, .. } | NoteRequestOp::Update { content, .. } => {
                json!(Note {
                    id: 1,
                    content: content.clone(),
                    pinned: false,
                    created_at: 0,
                    updated_at: 0,
                })
            }
            NoteRequestOp::SetPinned { .. }
            | NoteRequestOp::Delete { .. }
            | NoteRequestOp::Restore { .. } => json!(null),
            NoteRequestOp::Purge { .. } => json!(0),
        })
    }
}

fn backend() -> NoteBackend {
    NoteBackend::with_test_transport(Arc::new(EmptyNoteTransport))
}

fn window_for(cx: &mut TestAppContext, target: &DataTarget) -> Option<WindowHandle<NoteWindow>> {
    for handle in cx.windows() {
        if let Some(window) = handle.downcast::<NoteWindow>() {
            let matches = window
                .update(cx, |this, _, _| this.target == *target)
                .unwrap_or(false);
            if matches {
                return Some(window);
            }
        }
    }
    None
}

fn title_of(window: WindowHandle<NoteWindow>, cx: &TestAppContext) -> String {
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.window_title().unwrap_or_default()
}

#[gpui::test]
async fn note_windows_isolate_targets_and_reuse_within_target(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.init_colors();
        crossh_ui::theme::install_crossh_theme(cx);
    });

    let local = DataTarget::Local;
    let remote_a = DataTarget::Remote {
        name: "mac".to_string(),
        fingerprint: "a".repeat(64),
    };
    let remote_b = DataTarget::Remote {
        name: "linux".to_string(),
        fingerprint: "b".repeat(64),
    };
    let remote_a_rebound = DataTarget::Remote {
        name: "mac".to_string(),
        fingerprint: "c".repeat(64),
    };

    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), local.clone(), "Note".to_string());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(window_for(cx, &local).is_some());
    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), local.clone(), "Note".to_string());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "本地同目标复用窗口");
    assert_eq!(title_of(window_for(cx, &local).unwrap(), cx), "Note");

    // 远端目标即使与本地同路径（笔记无路径）也必须是独立窗口。
    let title_a = remote_window_title("mac");
    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), remote_a.clone(), title_a.clone());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert!(window_for(cx, &remote_a).is_some());
    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), remote_a.clone(), title_a.clone());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2, "同远端目标复用窗口");
    assert_eq!(title_of(window_for(cx, &remote_a).unwrap(), cx), title_a);

    // 两个远端同名不同指纹 / 不同名字都互不复用。
    let title_b = remote_window_title("linux");
    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), remote_b.clone(), title_b.clone());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), remote_b.clone(), title_b.clone());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    assert_eq!(title_of(window_for(cx, &remote_b).unwrap(), cx), title_b);

    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), remote_a_rebound.clone(), title_a.clone());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 4, "同名重配新指纹必须新开窗口");
    assert!(window_for(cx, &remote_a).is_some());
    assert!(window_for(cx, &remote_a_rebound).is_some());
    cx.update(|cx| {
        open_note_window_with_backend(cx, backend(), remote_a_rebound.clone(), title_a.clone());
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 4);
    assert_eq!(
        title_of(window_for(cx, &remote_a_rebound).unwrap(), cx),
        title_a
    );
    assert_eq!(title_of(window_for(cx, &remote_a).unwrap(), cx), title_a);
    assert_eq!(title_of(window_for(cx, &local).unwrap(), cx), "Note");
}
