//! 远端笔记目标的后台动作/挂起意图状态机测试。
//!
//! 用确定性传输层替身模拟 daemon：可注入「已提交但回执丢失」、断线、读取失败，
//! 断言草稿保留、迟到回执丢弃、挂起意图重放与 `op_id` 同进程重试去重。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::*;
use crate::test_support::expected;
use crate::window::actions::{ListErrorRetry, PendingAction, WriteKind};
use crossh_session::data::{DataError, NoteBackend, NoteTransport};
use crossh_session::data_protocol::NoteRequestOp;
use serde_json::{Value, json};

struct MockInner {
    live: Vec<Note>,
    deleted: Vec<Note>,
    next_id: i64,
    clock: i64,
    calls: Vec<NoteRequestOp>,
    op_cache: HashMap<String, Note>,
    purge_calls: Vec<i64>,
    recovered_from: Option<String>,
    fail_next_list: Option<DataError>,
    fail_next_delete: Option<DataError>,
    fail_next_restore: Option<DataError>,
    fail_next_pin: Option<DataError>,
    fail_next_update_before_commit: Option<DataError>,
    fail_next_create_before_commit: Option<DataError>,
    fail_next_create_after_commit: Option<DataError>,
}

struct MockNoteTransport {
    inner: Mutex<MockInner>,
}

impl MockNoteTransport {
    fn new(notes: Vec<Note>) -> Arc<Self> {
        let next_id = notes.iter().map(|note| note.id).max().unwrap_or(0) + 1;
        Arc::new(Self {
            inner: Mutex::new(MockInner {
                live: notes,
                deleted: Vec::new(),
                next_id,
                clock: 10_000,
                calls: Vec::new(),
                op_cache: HashMap::new(),
                purge_calls: Vec::new(),
                recovered_from: None,
                fail_next_list: None,
                fail_next_delete: None,
                fail_next_restore: None,
                fail_next_pin: None,
                fail_next_update_before_commit: None,
                fail_next_create_before_commit: None,
                fail_next_create_after_commit: None,
            }),
        })
    }

    fn calls(&self) -> Vec<NoteRequestOp> {
        self.inner.lock().unwrap().calls.clone()
    }

    fn live(&self) -> Vec<Note> {
        self.inner.lock().unwrap().live.clone()
    }

    fn content(&self, id: i64) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .live
            .iter()
            .find(|note| note.id == id)
            .map(|note| note.content.clone())
    }

    fn pinned(&self, id: i64) -> Option<bool> {
        self.inner
            .lock()
            .unwrap()
            .live
            .iter()
            .find(|note| note.id == id)
            .map(|note| note.pinned)
    }

    fn purge_calls(&self) -> Vec<i64> {
        self.inner.lock().unwrap().purge_calls.clone()
    }

    fn fail_next_list(&self, error: DataError) {
        self.inner.lock().unwrap().fail_next_list = Some(error);
    }

    fn fail_next_delete(&self, error: DataError) {
        self.inner.lock().unwrap().fail_next_delete = Some(error);
    }

    fn fail_next_restore(&self, error: DataError) {
        self.inner.lock().unwrap().fail_next_restore = Some(error);
    }

    fn fail_next_pin(&self, error: DataError) {
        self.inner.lock().unwrap().fail_next_pin = Some(error);
    }

    fn fail_next_update_before_commit(&self, error: DataError) {
        self.inner.lock().unwrap().fail_next_update_before_commit = Some(error);
    }

    fn fail_next_create_after_commit(&self, error: DataError) {
        self.inner.lock().unwrap().fail_next_create_after_commit = Some(error);
    }
}

impl NoteTransport for MockNoteTransport {
    fn execute(&self, op: &NoteRequestOp) -> Result<Value, DataError> {
        let mut state = self.inner.lock().unwrap();
        state.calls.push(op.clone());
        match op {
            NoteRequestOp::Open => Ok(json!({
                "recovered_from": state.recovered_from.clone()
            })),
            NoteRequestOp::List => {
                if let Some(error) = state.fail_next_list.take() {
                    return Err(error);
                }
                Ok(json!(state.live.clone()))
            }
            NoteRequestOp::Search { query } => {
                let matches: Vec<Note> = state
                    .live
                    .iter()
                    .filter(|note| note.content.contains(query.as_str()))
                    .cloned()
                    .collect();
                Ok(json!(matches))
            }
            NoteRequestOp::Create { content, op_id } => {
                if let Some(op_id) = op_id
                    && let Some(existing) = state.op_cache.get(op_id)
                {
                    return Ok(json!(existing.clone()));
                }
                if let Some(error) = state.fail_next_create_before_commit.take() {
                    return Err(error);
                }
                state.clock += 1;
                let note = Note {
                    id: state.next_id,
                    content: content.clone(),
                    pinned: false,
                    created_at: state.clock,
                    updated_at: state.clock,
                };
                state.next_id += 1;
                state.live.push(note.clone());
                if let Some(op_id) = op_id {
                    state.op_cache.insert(op_id.clone(), note.clone());
                }
                if let Some(error) = state.fail_next_create_after_commit.take() {
                    return Err(error);
                }
                Ok(json!(note))
            }
            NoteRequestOp::Update { id, content, op_id } => {
                if let Some(op_id) = op_id
                    && let Some(existing) = state.op_cache.get(op_id)
                {
                    return Ok(json!(existing.clone()));
                }
                if let Some(error) = state.fail_next_update_before_commit.take() {
                    return Err(error);
                }
                state.clock += 1;
                let updated_at = state.clock;
                let Some(note) = state.live.iter_mut().find(|note| note.id == *id) else {
                    return Err(DataError::new("not_found", "not_found"));
                };
                note.content = content.clone();
                note.updated_at = updated_at;
                let saved = note.clone();
                if let Some(op_id) = op_id {
                    state.op_cache.insert(op_id.clone(), saved.clone());
                }
                Ok(json!(saved))
            }
            NoteRequestOp::SetPinned { id, pinned } => {
                if let Some(error) = state.fail_next_pin.take() {
                    return Err(error);
                }
                let Some(note) = state.live.iter_mut().find(|note| note.id == *id) else {
                    return Err(DataError::new("not_found", "not_found"));
                };
                note.pinned = *pinned;
                Ok(json!(null))
            }
            NoteRequestOp::Delete { id } => {
                if let Some(error) = state.fail_next_delete.take() {
                    return Err(error);
                }
                let Some(index) = state.live.iter().position(|note| note.id == *id) else {
                    return Err(DataError::new("not_found", "not_found"));
                };
                let removed = state.live.remove(index);
                state.deleted.push(removed);
                Ok(json!(null))
            }
            NoteRequestOp::Restore { id } => {
                if let Some(error) = state.fail_next_restore.take() {
                    return Err(error);
                }
                let Some(index) = state.deleted.iter().position(|note| note.id == *id) else {
                    return Err(DataError::new("not_found", "not_found"));
                };
                let restored = state.deleted.remove(index);
                state.live.push(restored);
                Ok(json!(null))
            }
            NoteRequestOp::Purge { older_than_secs } => {
                state.purge_calls.push(*older_than_secs);
                Ok(json!(0usize))
            }
        }
    }
}

fn window_with_mock(
    cx: &mut TestAppContext,
    transport: Arc<MockNoteTransport>,
) -> gpui::WindowHandle<NoteWindow> {
    let backend = NoteBackend::with_test_transport(transport);
    let target = DataTarget::Remote {
        name: "mock".to_string(),
        fingerprint: "f".repeat(64),
    };
    let window = cx.add_window(move |window, cx| {
        NoteWindow::new_with_backend(window, backend.clone(), target.clone(), cx)
    });
    cx.run_until_parked();
    window
}

#[gpui::test]
fn note_remote_attach_purges_and_shows_recovery_notice(cx: &mut TestAppContext) {
    let a = sample_note(1, "remote note");
    let transport = MockNoteTransport::new(vec![a.clone()]);
    transport.inner.lock().unwrap().recovered_from = Some("note.db.corrupt.42".to_string());
    let window = window_with_mock(cx, transport.clone());

    assert_eq!(transport.purge_calls(), vec![SOFT_DELETE_RETENTION_SECS]);
    let calls = transport.calls();
    assert!(calls.iter().any(|op| matches!(op, NoteRequestOp::Open)));
    assert!(
        calls
            .iter()
            .any(|op| matches!(op, NoteRequestOp::Purge { .. }))
    );
    assert!(calls.iter().any(|op| matches!(op, NoteRequestOp::List)));

    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.notes.len(), 1);
            assert_eq!(note_window.selected_id, Some(a.id));
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "remote note"
            );
            let notice = note_window
                .recovery_notice
                .clone()
                .expect("recovered_from 应展示备份恢复提示");
            assert!(
                notice.contains("note.db.corrupt.42"),
                "提示应带备份路径：{notice}"
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_remote_read_failure_keeps_old_list(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let b = sample_note(2, "second");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());
    transport.fail_next_list(DataError::new("disconnected", "connection lost"));

    window
        .update(cx, |note_window, _window, cx| note_window.reload_notes(cx))
        .unwrap();
    cx.run_until_parked();
    let load_failed =
        rust_i18n::t!("note.remote.load_failed", error = "connection lost").to_string();
    assert_ne!(load_failed, "note.remote.load_failed");
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.notes.len(), 2, "读取失败必须保留旧列表");
            assert_eq!(note_window.selected_id, Some(a.id));
            assert_eq!(note_window.content_state.read(cx).value().as_str(), "first");
            assert_eq!(
                note_window.list_error.as_deref(),
                Some(load_failed.as_str())
            );
        })
        .unwrap();
}

#[gpui::test]
fn note_remote_late_read_does_not_overwrite_new_edit(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let transport = MockNoteTransport::new(vec![a.clone()]);
    let window = window_with_mock(cx, transport);

    window
        .update(cx, |note_window, _window, cx| {
            note_window.reload_notes(cx); // 列表读取在途
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("late edit", cx));
            assert!(note_window.is_dirty(cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.selected_id, Some(a.id));
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "late edit",
                "迟到回执不得覆盖读取开始后的新编辑"
            );
            assert!(note_window.is_dirty(cx));
        })
        .unwrap();
}

#[gpui::test]
fn note_remote_save_interrupt_defers_select_until_success(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let b = sample_note(2, "second");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());

    window
        .update(cx, |note_window, window, cx| {
            assert_eq!(note_window.selected_id, Some(a.id));
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("a draft", cx));
            note_window.select_note_focused(b.id, window, cx);
            assert_eq!(note_window.selected_id, Some(a.id), "保存成功前不得切走");
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "a draft"
            );
            assert_eq!(
                note_window.write_in_flight.as_ref().map(|write| write.kind),
                Some(WriteKind::Save)
            );
            assert!(matches!(
                note_window.pending_action,
                Some(PendingAction::Select { id, .. }) if id == b.id
            ));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(
                note_window.selected_id,
                Some(b.id),
                "保存成功后重放选择意图"
            );
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "second"
            );
            assert!(!note_window.is_dirty(cx));
        })
        .unwrap();
    assert_eq!(transport.content(a.id).as_deref(), Some("a draft"));
}

#[gpui::test]
fn note_remote_save_failure_keeps_draft_and_retry_reuses_op_id(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let b = sample_note(2, "second");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());
    transport.fail_next_update_before_commit(DataError::new("disconnected", "connection lost"));

    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("a draft", cx));
            note_window.select_note_focused(b.id, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            assert_eq!(note_window.selected_id, Some(a.id), "保存失败保持原笔记");
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "a draft"
            );
            assert!(note_window.is_dirty(cx), "保存失败保留未保存状态");
            assert!(
                note_window.pending_action.is_none(),
                "失败丢弃挂起的切换意图"
            );
            let message = note_window.persist_error.clone().expect("显示可重试错误");
            assert!(message.contains("connection lost"), "错误可见：{message}");
            assert_eq!(
                note_window.persist_error_code.as_deref(),
                Some("connection lost")
            );
            note_window.save_current(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.persist_error, None);
            assert!(!note_window.is_dirty(cx));
            assert_eq!(note_window.selected_id, Some(a.id));
        })
        .unwrap();
    assert_eq!(transport.content(a.id).as_deref(), Some("a draft"));
    let update_op_ids: Vec<Option<String>> = transport
        .calls()
        .into_iter()
        .filter_map(|op| match op {
            NoteRequestOp::Update { op_id, .. } => Some(op_id),
            _ => None,
        })
        .collect();
    assert_eq!(update_op_ids.len(), 2);
    assert_eq!(
        update_op_ids[0], update_op_ids[1],
        "同内容重试必须复用 op_id"
    );
    assert!(update_op_ids[0].is_some());
}

#[gpui::test]
fn note_remote_create_retry_reuses_op_id_without_duplicate(cx: &mut TestAppContext) {
    let transport = MockNoteTransport::new(Vec::new());
    let window = window_with_mock(cx, transport.clone());
    transport.fail_next_create_after_commit(DataError::new("timeout", "timeout waiting for reply"));

    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("new draft", cx));
            note_window.save_current(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert!(note_window.is_dirty(cx));
            assert_eq!(note_window.selected_id, None);
            assert!(note_window.persist_error.is_some());
            assert_eq!(
                note_window.persist_error_code.as_deref(),
                Some("timeout waiting for reply")
            );
        })
        .unwrap();
    assert_eq!(transport.live().len(), 1, "首次已提交到 mock 库但回执丢失");

    window
        .update(cx, |note_window, window, cx| {
            note_window.save_current(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.persist_error, None);
            assert!(!note_window.is_dirty(cx));
            assert_eq!(note_window.selected_id, Some(1));
            assert_eq!(note_window.notes.len(), 1, "重试后列表只出现一条");
        })
        .unwrap();
    assert_eq!(transport.live().len(), 1, "op_id 去重不得新增第二条");
    let create_op_ids: Vec<Option<String>> = transport
        .calls()
        .into_iter()
        .filter_map(|op| match op {
            NoteRequestOp::Create { op_id, .. } => Some(op_id),
            _ => None,
        })
        .collect();
    assert_eq!(create_op_ids.len(), 2);
    assert_eq!(
        create_op_ids[0], create_op_ids[1],
        "创建重试必须复用同一 op_id"
    );
    assert!(create_op_ids[0].is_some());
    assert_eq!(transport.content(1).as_deref(), Some("new draft"));
}

#[gpui::test]
fn note_remote_close_defers_until_save_completes(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let transport = MockNoteTransport::new(vec![a.clone()]);
    let window = window_with_mock(cx, transport.clone());

    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("close draft", cx));
            note_window.request_close(window, cx);
            assert!(matches!(
                note_window.pending_action,
                Some(PendingAction::Close)
            ));
            assert!(note_window.write_in_flight.is_some());
        })
        .unwrap();
    assert!(
        window.update(cx, |_, _, _| ()).is_ok(),
        "保存成功前不得关窗"
    );
    cx.run_until_parked();
    assert!(
        window.update(cx, |_, _, _| ()).is_err(),
        "保存成功后重放关窗"
    );
    assert_eq!(transport.content(a.id).as_deref(), Some("close draft"));
}

#[gpui::test]
fn note_remote_new_defers_until_save_completes(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let transport = MockNoteTransport::new(vec![a.clone()]);
    let window = window_with_mock(cx, transport.clone());

    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("draft for a", cx));
            note_window.new_note(window, cx);
            assert!(matches!(
                note_window.pending_action,
                Some(PendingAction::New)
            ));
            assert_eq!(note_window.selected_id, Some(a.id));
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "draft for a"
            );
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.selected_id, None, "保存成功后新建草稿落地");
            assert_eq!(note_window.content_state.read(cx).value().as_str(), "");
            assert!(!note_window.is_dirty(cx));
        })
        .unwrap();
    assert_eq!(transport.content(a.id).as_deref(), Some("draft for a"));
}

#[gpui::test]
fn note_remote_delete_failure_keeps_state_and_undo_restores(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let b = sample_note(2, "second");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());
    transport.fail_next_delete(DataError::new("disconnected", "connection lost"));

    window
        .update(cx, |note_window, window, cx| {
            note_window.delete_current(window, cx);
            note_window.delete_current(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let delete_failed = expected("note.error.delete_failed");
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.selected_id, Some(a.id), "删除失败保持原选中");
            assert_eq!(note_window.content_state.read(cx).value().as_str(), "first");
            assert_eq!(note_window.notes.len(), 2);
            assert_eq!(
                note_window.list_error.as_deref(),
                Some(delete_failed.as_str())
            );
            assert_eq!(note_window.list_error_retry, ListErrorRetry::Delete(a.id));
            assert!(note_window.pending_restore_id.is_none());
        })
        .unwrap();

    window
        .update(cx, |note_window, _window, cx| {
            note_window.retry_list_error(cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, window, cx| {
            assert_eq!(note_window.pending_restore_id, Some(a.id));
            assert_eq!(note_window.notes.len(), 1);
            assert_eq!(note_window.selected_id, Some(b.id));
            assert_eq!(
                note_window.content_state.read(cx).value().as_str(),
                "second"
            );
            note_window.undo_delete(a.id, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.pending_restore_id, None);
            assert_eq!(note_window.selected_id, Some(a.id));
            assert_eq!(note_window.content_state.read(cx).value().as_str(), "first");
            assert_eq!(note_window.notes.len(), 2);
        })
        .unwrap();
}

#[gpui::test]
fn note_remote_restore_failure_keeps_undo_and_retry_restores(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let b = sample_note(2, "second");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());

    window
        .update(cx, |note_window, window, cx| {
            note_window.delete_current(window, cx);
            note_window.delete_current(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(note_window.pending_restore_id, Some(a.id));
        })
        .unwrap();

    transport.fail_next_restore(DataError::new("timeout", "timeout waiting for reply"));
    window
        .update(cx, |note_window, window, cx| {
            note_window.undo_delete(a.id, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let expected_restore = rust_i18n::t!(
        "note.remote.restore_failed",
        error = "timeout waiting for reply"
    )
    .to_string();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(
                note_window.pending_restore_id,
                Some(a.id),
                "失败保留撤销目标"
            );
            assert_eq!(note_window.notes.len(), 1, "失败保持原列表");
            assert_eq!(
                note_window.list_error.as_deref(),
                Some(expected_restore.as_str())
            );
            assert_eq!(
                note_window.list_error_retry,
                ListErrorRetry::Restore(a.id),
                "Retry 必须重试同一恢复操作"
            );
            assert_eq!(note_window.persist_error, None);
        })
        .unwrap();

    window
        .update(cx, |note_window, _window, cx| {
            note_window.retry_list_error(cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert_eq!(note_window.pending_restore_id, None);
            assert_eq!(note_window.list_error, None);
            assert_eq!(note_window.notes.len(), 2);
            assert_eq!(note_window.selected_id, Some(a.id));
        })
        .unwrap();
    assert_eq!(transport.live().len(), 2);
}

#[gpui::test]
fn note_remote_pin_failure_shows_pin_error_and_retry_pins(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let b = sample_note(2, "second");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());

    transport.fail_next_pin(DataError::new("busy", "daemon busy"));
    window
        .update(cx, |note_window, _window, cx| {
            note_window.toggle_pin(b.id, cx)
        })
        .unwrap();
    cx.run_until_parked();
    let expected_pin = rust_i18n::t!("note.remote.pin_failed", error = "daemon busy").to_string();
    window
        .update(cx, |note_window, _window, _cx| {
            assert!(
                !note_window
                    .notes
                    .iter()
                    .find(|n| n.id == b.id)
                    .unwrap()
                    .pinned
            );
            assert_eq!(
                note_window.list_error.as_deref(),
                Some(expected_pin.as_str())
            );
            assert_eq!(
                note_window.list_error_retry,
                ListErrorRetry::Pin {
                    id: b.id,
                    pinned: true,
                }
            );
            assert_eq!(note_window.persist_error, None, "置顶失败不得显示保存错误");
        })
        .unwrap();

    window
        .update(cx, |note_window, _window, cx| {
            note_window.retry_list_error(cx)
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert!(
                note_window
                    .notes
                    .iter()
                    .find(|n| n.id == b.id)
                    .unwrap()
                    .pinned
            );
            assert_eq!(note_window.list_error, None);
        })
        .unwrap();
    assert_eq!(transport.pinned(b.id), Some(true));
    let pin_calls: Vec<bool> = transport
        .calls()
        .into_iter()
        .filter_map(|op| match op {
            NoteRequestOp::SetPinned { pinned, .. } => Some(pinned),
            _ => None,
        })
        .collect();
    assert_eq!(pin_calls, vec![true, true], "Retry 必须重试相同置顶意图");
}

#[gpui::test]
fn note_remote_system_close_guard_saves_dirty_draft(cx: &mut TestAppContext) {
    let a = sample_note(1, "first");
    let transport = MockNoteTransport::new(vec![a.clone()]);
    let window = window_with_mock(cx, transport.clone());

    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("close draft", cx));
            assert!(
                !note_window.should_close_window(cx),
                "脏草稿的系统关窗必须先拦截并启动保存"
            );
            assert!(matches!(
                note_window.pending_action,
                Some(PendingAction::Close)
            ));
            assert!(note_window.write_in_flight.is_some());
            note_window.request_close(window, cx);
        })
        .unwrap();
    assert!(
        window.update(cx, |_, _, _| ()).is_ok(),
        "保存完成前不得关窗"
    );
    cx.run_until_parked();
    assert!(
        window.update(cx, |_, _, _| ()).is_err(),
        "保存成功后重放关闭"
    );
    assert_eq!(transport.content(a.id).as_deref(), Some("close draft"));
}

#[gpui::test]
fn note_remote_search_pin_and_error_code(cx: &mut TestAppContext) {
    let a = sample_note(1, "alpha matchable");
    let b = sample_note(2, "beta");
    let transport = MockNoteTransport::new(vec![a.clone(), b.clone()]);
    let window = window_with_mock(cx, transport.clone());

    window
        .update(cx, |note_window, _window, cx| {
            note_window.search_query = TextEditingState::new("matchable");
            note_window.reload_notes(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.notes.len(), 1);
            assert_eq!(note_window.notes[0].id, a.id);
            assert_eq!(note_window.selected_id, Some(a.id));
            note_window.search_query = TextEditingState::new("");
            note_window.reload_notes(cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(note_window.notes.len(), 2);
            note_window.toggle_pin(b.id, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, _cx| {
            assert!(
                note_window
                    .notes
                    .iter()
                    .find(|note| note.id == b.id)
                    .unwrap()
                    .pinned
            );
        })
        .unwrap();
    assert_eq!(transport.pinned(b.id), Some(true));
    assert!(
        transport
            .calls()
            .iter()
            .any(|op| { matches!(op, NoteRequestOp::Search { query } if query == "matchable") })
    );

    transport
        .fail_next_update_before_commit(DataError::new("content_too_large", "content too large"));
    window
        .update(cx, |note_window, window, cx| {
            note_window
                .content_state
                .update(cx, |state, cx| state.set_value_simple("alpha changed", cx));
            note_window.save_current(window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |note_window, _window, cx| {
            assert_eq!(
                note_window.persist_error_code.as_deref(),
                Some("content_too_large"),
                "稳定错误码必须透传"
            );
            assert!(
                note_window
                    .persist_error
                    .as_deref()
                    .unwrap()
                    .contains("MiB")
            );
            assert!(note_window.is_dirty(cx));
        })
        .unwrap();
}
