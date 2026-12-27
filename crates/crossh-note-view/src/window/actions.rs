//! Note 窗口后台动作与挂起意图状态机。
//!
//! 所有笔记库操作都投递到 `background_executor`；主线程只应用回执并推进
//! `pending_action`。写操作同一时刻只有一个在途，期间的切换/新建/刷新/关窗等
//! 意图排队，成功才落地；失败/超时保留草稿、脏状态与旧列表。

use crossh_core::i18n::text;
use crossh_editor::input::Rope;
use crossh_note::{Note, NoteStore};
use crossh_session::data::NoteBackend;
use crossh_ui_component::TextPointerEvent;
use gpui::{App, ClipboardItem, Context, Focusable, KeyDownEvent, ScrollStrategy, Window};

use super::super::format::persist_error_message;
use super::super::nav::{NoteNavMove, nav_target};
use super::{
    AUTOSAVE_DEBOUNCE, EditingKeystroke, NoteWindow, SEARCH_DEBOUNCE, SOFT_DELETE_RETENTION_SECS,
    apply_pointer_selection, handle_text_editing_key, note_precedes,
};

/// 在途写操作类别：决定失败文案与收尾分支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WriteKind {
    Save,
    Delete(i64),
    Restore(i64),
    Pin { id: i64, pinned: bool },
}

/// 写操作成功/失败有些收尾依赖发起时的目标与内容，留在在途记录里而不是闭包里。
pub(super) struct InFlightWrite {
    pub(super) kind: WriteKind,
    pub(super) raw: Option<String>,
}

/// 选中一条笔记后要附加的效果（列表点击/键盘导航/恢复撤销）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SelectEffect {
    pub(super) focus_content: bool,
    pub(super) exit_compact_list: bool,
    pub(super) scroll_to: Option<usize>,
}

impl SelectEffect {
    #[cfg(test)]
    fn plain() -> Self {
        Self {
            focus_content: false,
            exit_compact_list: false,
            scroll_to: None,
        }
    }

    fn focused() -> Self {
        Self {
            focus_content: true,
            exit_compact_list: true,
            scroll_to: None,
        }
    }
}

/// 在途写操作期间被推迟的用户意图；成功回执后重放，失败则丢弃保持原状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PendingAction {
    Select { id: i64, effect: SelectEffect },
    New,
    Reload,
    Close,
    Delete { id: i64 },
    Restore { id: i64 },
    Pin { id: i64 },
    Save,
}

/// 同一次保存意图重试时复用 `op_id`，内容或目标变化才换新。
#[derive(Clone, Debug)]
pub(super) struct RetrySave {
    target_id: Option<i64>,
    content: String,
    update_op_id: String,
    create_op_id: String,
}

/// 列表查询完成后的附加动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReloadFollowup {
    None,
    RestoreSelect { id: i64 },
}

/// 列表错误横幅的重试动作：查询失败重载列表，恢复/置顶失败重试原写操作。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum ListErrorRetry {
    #[default]
    Reload,
    Delete(i64),
    Restore(i64),
    Pin {
        id: i64,
        pinned: bool,
    },
}

/// 列表读取目的：普通刷新只更新列表；Reload 才做选中/编辑器落地。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListPurpose {
    RefreshOnly,
    Reload(ReloadFollowup),
}

impl NoteWindow {
    // ---- 库挂载 / 重试 ----

    pub(super) fn start_local_open(&mut self, cx: &mut Context<Self>) {
        if self.open_in_flight {
            return;
        }
        self.open_in_flight = true;
        let handle = self.window_handle;
        cx.spawn(async move |_weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async { NoteStore::open_default() })
                .await;
            if let Some(window) = handle.downcast::<NoteWindow>() {
                let _ = window.update(cx, |this, _window, cx| {
                    this.open_in_flight = false;
                    match result {
                        Ok(store) => {
                            this.store_error = None;
                            this.backend = Some(NoteBackend::local(store));
                            this.start_attach_backend(cx);
                        }
                        Err(error) => {
                            log::warn!("note store open failed: {error}");
                            this.store_error = Some(if this.target.is_local() {
                                rust_i18n::t!("note.error.store_open", error = error).to_string()
                            } else {
                                rust_i18n::t!("note.remote.store_open", error = error).to_string()
                            });
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    /// 挂上已存在的 backend：后台执行 daemon 侧/本地打开、过期软删清理，再加载列表。
    pub(super) fn start_attach_backend(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        if self.open_in_flight {
            return;
        }
        self.open_in_flight = true;
        let handle = self.window_handle;
        cx.spawn(async move |_weak, cx| {
            let (open, purge_error) = cx
                .background_executor()
                .spawn(async move {
                    let open = backend.open();
                    let purge_error = if open.is_ok() {
                        backend.purge_deleted(SOFT_DELETE_RETENTION_SECS).err()
                    } else {
                        None
                    };
                    (open, purge_error)
                })
                .await;
            if let Some(window) = handle.downcast::<NoteWindow>() {
                let _ = window.update(cx, |this, _window, cx| {
                    this.open_in_flight = false;
                    match open {
                        Ok(info) => {
                            this.store_error = None;
                            this.recovery_notice = info.recovered_from.map(|path| {
                                rust_i18n::t!("note.error.recovered_backup", path = path)
                                    .to_string()
                            });
                            if let Some(error) = purge_error {
                                log::warn!("note purge_deleted failed: {error}");
                            }
                            this.reload_notes(cx);
                        }
                        Err(error) => {
                            log::warn!("note store open failed: {error}");
                            this.store_error = Some(if this.target.is_local() {
                                rust_i18n::t!("note.error.store_open", error = error).to_string()
                            } else {
                                rust_i18n::t!("note.remote.store_open", error = error).to_string()
                            });
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn retry_open_store(&mut self, cx: &mut Context<Self>) {
        if self.open_in_flight {
            return;
        }
        if self.backend.is_some() {
            self.start_attach_backend(cx);
        } else {
            self.start_local_open(cx);
        }
        cx.notify();
    }

    /// 公共后台闭包：`work` 在 `background_executor` 执行，回执在主线程带 `Window` 应用。
    fn spawn_backend<T, F, D>(&self, cx: &mut Context<Self>, backend: NoteBackend, work: F, done: D)
    where
        T: Send + 'static,
        F: FnOnce(NoteBackend) -> T + Send + 'static,
        D: FnOnce(&mut NoteWindow, &mut Window, &mut Context<NoteWindow>, T) + 'static,
    {
        let handle = self.window_handle;
        cx.spawn(async move |_weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(backend) })
                .await;
            if let Some(window) = handle.downcast::<NoteWindow>() {
                let _ = window.update(cx, |this, window, cx| done(this, window, cx, result));
            }
        })
        .detach();
    }

    // ---- 列表读取 ----

    fn start_list_query(&mut self, cx: &mut Context<Self>, purpose: ListPurpose) {
        let Some(backend) = self.backend.clone() else {
            if let ListPurpose::Reload(followup) = purpose {
                self.finish_reload(followup, None, cx, false);
            }
            return;
        };
        self.list_generation = self.list_generation.wrapping_add(1);
        self.list_in_flight = true;
        let generation = self.list_generation;
        let version = self.notes_version;
        let query = self.search_query.value.trim().to_string();
        self.spawn_backend(
            cx,
            backend,
            move |backend| {
                if query.is_empty() {
                    backend.list()
                } else {
                    backend.search(&query)
                }
            },
            move |this, window, cx, result| {
                if this.list_generation == generation {
                    this.list_in_flight = false;
                }
                // 迟到的旧代际或写操作已改变列表状态时丢弃回执。
                if this.list_generation != generation || this.notes_version != version {
                    return;
                }
                match result {
                    Ok(notes) => {
                        this.apply_notes_list(notes);
                        if let ListPurpose::Reload(followup) = purpose {
                            this.finish_reload(followup, Some(window), cx, true);
                        }
                    }
                    Err(error) => {
                        log::warn!("note query failed: {error}");
                        this.list_error = Some(if !this.target.is_local() {
                            rust_i18n::t!("note.remote.load_failed", error = error).to_string()
                        } else {
                            text("note.error.query_failed")
                        });
                        this.list_error_retry = ListErrorRetry::Reload;
                    }
                }
                cx.notify();
            },
        );
    }

    #[cfg(test)]
    pub(super) fn refresh_list(&mut self, cx: &mut Context<Self>) {
        self.start_list_query(cx, ListPurpose::RefreshOnly);
    }

    fn apply_notes_list(&mut self, notes: Vec<Note>) {
        self.char_counts = notes
            .iter()
            .map(|note| (note.id, note.content.chars().count()))
            .collect();
        self.notes = notes;
        self.list_error = None;
        self.list_notice = None;
    }

    fn finish_reload(
        &mut self,
        followup: ReloadFollowup,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
        respect_dirty: bool,
    ) {
        let dirty = respect_dirty && self.is_dirty(cx);
        if !dirty {
            self.reconcile_selection_after_reload(cx);
        }
        match followup {
            ReloadFollowup::None => {}
            ReloadFollowup::RestoreSelect { id } => {
                if self.notes.iter().any(|note| note.id == id) {
                    if dirty {
                        // 读取期间用户又编辑了草稿：先保存草稿，成功后再选中恢复项。
                        self.pending_action = Some(PendingAction::Select {
                            id,
                            effect: SelectEffect::focused(),
                        });
                        self.start_save(cx);
                    } else {
                        self.apply_select_id(id, cx);
                        if self.compact_layout && self.selected_id == Some(id) {
                            self.compact_list_open = false;
                        }
                        if let Some(window) = window {
                            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
                        }
                    }
                } else {
                    self.list_notice = Some(text("note.error.restored_hidden"));
                }
            }
        }
    }

    fn reconcile_selection_after_reload(&mut self, cx: &mut Context<Self>) {
        let still_exists = self
            .selected_id
            .is_some_and(|id| self.notes.iter().any(|note| note.id == id));
        if !still_exists {
            self.selected_id = None;
        }
        if self.selected_id.is_none() && !self.notes.is_empty() {
            let first = self.notes[0].clone();
            self.pending_delete_id = None;
            self.selected_id = Some(first.id);
            self.reset_find(cx);
            self.content_state.update(cx, |state, cx| {
                state.set_value_simple(first.content.clone(), cx);
            });
            self.snapshot_loaded(cx);
            self.preview = false;
        } else if self.selected_id.is_none() {
            self.reset_find(cx);
            self.content_state
                .update(cx, |state, cx| state.set_value_simple("", cx));
            self.snapshot_loaded(cx);
        }
    }

    // ---- 列表/搜索 ----

    pub(super) fn on_search_changed(&mut self, cx: &mut Context<Self>) {
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            this.update(cx, |this, cx| {
                if this.search_generation != generation {
                    return;
                }
                this.reload_notes(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn clear_search_on_escape(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.search_focus.is_focused(window) || self.search_query.value.is_empty() {
            return false;
        }
        self.search_query.clear();
        self.on_search_changed(cx);
        cx.notify();
        true
    }

    pub(super) fn handle_search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.key == "escape" {
            if self.clear_search_on_escape(window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        let primary = ks.modifiers.control || ks.modifiers.platform;
        let paste_text = if primary && ks.key == "v" {
            cx.read_from_clipboard()
                .and_then(|item| item.text().map(|s| s.to_string()))
        } else {
            None
        };
        let editing_ks = EditingKeystroke {
            key: ks.key.clone(),
            key_char: ks.key_char.clone(),
            control: ks.modifiers.control,
            platform: ks.modifiers.platform,
            shift: ks.modifiers.shift,
        };
        let result =
            handle_text_editing_key(&mut self.search_query, &editing_ks, paste_text.as_deref());
        if let Some(text) = result.copy_text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if result.handled {
            self.on_search_changed(cx);
            cx.notify();
            cx.stop_propagation();
        }
    }

    pub(super) fn handle_search_pointer(
        &mut self,
        event: &TextPointerEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if apply_pointer_selection(&mut self.search_query, event) {
            cx.notify();
        }
    }

    // ---- 选中 / 导航 ----

    fn apply_select_id(&mut self, id: i64, cx: &mut Context<Self>) {
        self.pending_delete_id = None;
        let Some(note) = self.notes.iter().find(|note| note.id == id).cloned() else {
            self.selected_id = None;
            self.snapshot_loaded(cx);
            return;
        };
        self.selected_id = Some(id);
        self.pending_restore_id = None;
        self.reset_find(cx);
        self.content_state.update(cx, |state, cx| {
            state.set_value_simple(note.content.clone(), cx)
        });
        self.snapshot_loaded(cx);
        self.preview = false;
    }

    fn apply_select_effect(
        &mut self,
        id: i64,
        effect: &SelectEffect,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.selected_id != Some(id) {
            return;
        }
        if effect.exit_compact_list && self.compact_layout {
            self.compact_list_open = false;
        }
        if let Some(index) = effect.scroll_to {
            self.list_scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        if effect.focus_content
            && let Some(window) = window
        {
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn select_note_with_effect(
        &mut self,
        id: i64,
        effect: SelectEffect,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.selected_id == Some(id) {
            self.apply_select_effect(id, &effect, window, cx);
            return;
        }
        self.clear_stale_empty_error(cx);
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Select {
                id,
                effect: effect.clone(),
            });
            cx.notify();
            return;
        }
        if self.needs_persist_before_navigation(cx) {
            self.pending_action = Some(PendingAction::Select {
                id,
                effect: effect.clone(),
            });
            self.start_save(cx);
            return;
        }
        self.apply_select_id(id, cx);
        self.apply_select_effect(id, &effect, window, cx);
    }

    #[cfg(test)]
    pub(super) fn select_note(&mut self, id: i64, cx: &mut Context<Self>) {
        self.select_note_with_effect(id, SelectEffect::plain(), None, cx);
    }

    pub(super) fn select_note_focused(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_note_with_effect(id, SelectEffect::focused(), Some(window), cx);
    }

    pub(super) fn toggle_compact_list(&mut self, cx: &mut Context<Self>) {
        if self.compact_layout {
            self.compact_list_open = !self.compact_list_open;
            cx.notify();
        }
    }

    pub(crate) fn visible_list_width(&self, viewport_width: f32) -> f32 {
        if self.compact_layout && !self.compact_list_open {
            0.
        } else {
            super::clamped_list_width_for_viewport(self.list_width.get(), viewport_width)
        }
    }

    fn move_to_index(&mut self, next: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.notes.get(next) else {
            return;
        };
        let id = note.id;
        let effect = SelectEffect {
            focus_content: true,
            exit_compact_list: false,
            scroll_to: Some(next),
        };
        self.select_note_with_effect(id, effect, Some(window), cx);
        // 与旧行为一致：无论选中是否被脏保护拦下，都聚焦编辑器。
        window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
    }

    pub(super) fn move_selection(
        &mut self,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection_by(NoteNavMove::from_direction(delta), window, cx);
    }

    pub(super) fn move_selection_by(
        &mut self,
        mv: NoteNavMove,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .selected_id
            .and_then(|id| self.notes.iter().position(|note| note.id == id));
        let Some(next) = nav_target(current, self.notes.len(), mv) else {
            return;
        };
        self.move_to_index(next, window, cx);
    }

    pub(super) fn on_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_menu.is_some() {
            self.close_context_menu(cx);
            return;
        }
        if self.preview {
            self.toggle_preview(window, cx);
        } else {
            self.request_close(window, cx);
        }
    }

    // ---- 写操作：保存 / 自动保存 ----

    fn next_op_id(&mut self) -> String {
        self.op_seq = self.op_seq.wrapping_add(1);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!("note-{}-{nanos}-{}", std::process::id(), self.op_seq)
    }

    fn clear_stale_empty_error(&mut self, cx: &App) {
        if self.persist_error_code.as_deref() == Some("empty_content")
            && !self.is_clearing_existing_note(cx)
        {
            self.persist_error = None;
            self.persist_error_code = None;
        }
    }

    fn needs_persist_before_navigation(&self, cx: &App) -> bool {
        self.backend.is_some() && self.is_dirty(cx) && !self.is_clearing_existing_note(cx)
    }

    fn snapshot_persisted(&mut self, raw: &str, _cx: &App) {
        if self.persist_error_code.as_deref() == Some("empty_content") {
            self.persist_error = None;
            self.persist_error_code = None;
        }
        self.loaded = self.selected_id.map(|id| (id, Rope::from(raw)));
    }

    fn start_save(&mut self, cx: &mut Context<Self>) {
        if self.write_in_flight.is_some() {
            return;
        }
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.clear_stale_empty_error(cx);
        let raw = self.content_state.read(cx).text().to_string();
        if raw.chars().all(char::is_whitespace) {
            return;
        }
        let target_id = self.selected_id;
        let retry = match &self.retry_save {
            Some(retry) if retry.target_id == target_id && retry.content == raw => retry.clone(),
            _ => {
                let update_op_id = self.next_op_id();
                let create_op_id = self.next_op_id();
                let retry = RetrySave {
                    target_id,
                    content: raw.clone(),
                    update_op_id,
                    create_op_id,
                };
                self.retry_save = Some(retry.clone());
                retry
            }
        };
        self.write_in_flight = Some(InFlightWrite {
            kind: WriteKind::Save,
            raw: Some(raw.clone()),
        });
        let update_op_id = retry.update_op_id;
        let create_op_id = retry.create_op_id;
        self.spawn_backend(
            cx,
            backend,
            move |backend| match target_id {
                Some(id) => match backend.update(id, &raw, Some(&update_op_id)) {
                    Err(error) if error == "not_found" => backend.create(&raw, Some(&create_op_id)),
                    other => other,
                },
                None => backend.create(&raw, Some(&create_op_id)),
            },
            move |this, window, cx, result| this.finish_save(result, window, cx),
        );
        cx.notify();
    }

    fn finish_save(
        &mut self,
        result: Result<Note, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inflight) = self.write_in_flight.take() else {
            return;
        };
        debug_assert_eq!(inflight.kind, WriteKind::Save);
        match result {
            Ok(note) => {
                self.persist_error = None;
                self.persist_error_code = None;
                self.retry_save = None;
                self.selected_id = Some(note.id);
                let persisted = inflight.raw.unwrap_or_default();
                self.upsert_note_in_place(note);
                self.snapshot_persisted(&persisted, cx);
                self.finish_write_success(window, cx, None);
            }
            Err(error) => self.fail_write(error, window, cx, WriteKind::Save),
        }
    }

    fn upsert_note_in_place(&mut self, note: Note) {
        self.notes_version = self.notes_version.wrapping_add(1);
        self.char_counts
            .insert(note.id, note.content.chars().count());
        if let Some(existing) = self
            .notes
            .iter_mut()
            .find(|existing| existing.id == note.id)
        {
            existing.content = note.content;
            existing.updated_at = note.updated_at;
            existing.pinned = note.pinned;
            return;
        }
        if !self.search_query.value.trim().is_empty() {
            return;
        }
        let at = self
            .notes
            .iter()
            .position(|existing| note_precedes(&note, existing))
            .unwrap_or(self.notes.len());
        self.notes.insert(at, note);
    }

    pub(super) fn save_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_stale_empty_error(cx);
        if self.is_clearing_existing_note(cx) {
            self.persist_error = Some(persist_error_message("empty_content"));
            self.persist_error_code = Some("empty_content".to_string());
            cx.notify();
            return;
        }
        if self
            .content_state
            .read(cx)
            .text()
            .chars()
            .all(char::is_whitespace)
        {
            return;
        }
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Save);
            cx.notify();
            return;
        }
        if self.backend.is_none() {
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
            cx.notify();
            return;
        }
        if !self.is_dirty(cx) {
            self.start_list_query(cx, ListPurpose::RefreshOnly);
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
            cx.notify();
            return;
        }
        self.pending_action = Some(PendingAction::Save);
        self.start_save(cx);
        window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        self.autosave_generation = self.autosave_generation.wrapping_add(1);
        let generation = self.autosave_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTOSAVE_DEBOUNCE).await;
            this.update(cx, |this, cx| {
                if this.autosave_generation != generation {
                    return;
                }
                this.autosave(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn autosave(&mut self, cx: &mut Context<Self>) {
        self.clear_stale_empty_error(cx);
        let raw_blank = self
            .content_state
            .read(cx)
            .text()
            .chars()
            .all(char::is_whitespace);
        if self.write_in_flight.is_none()
            && self.backend.is_some()
            && self.is_dirty(cx)
            && !self.is_clearing_existing_note(cx)
            && !raw_blank
        {
            self.start_save(cx);
            if self.write_in_flight.is_none() {
                log::warn!("note autosave failed");
            }
        }
        cx.notify();
    }

    // ---- 写操作收尾 / 挂起意图重放 ----

    fn finish_write_success(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        refresh: Option<ListPurpose>,
    ) {
        if let Some(action) = self.pending_action.take() {
            self.replay_pending_action(action, window, cx);
        } else if let Some(purpose) = refresh {
            self.start_list_query(cx, purpose);
        }
        if self.backend.is_some()
            && self.write_in_flight.is_none()
            && self.is_dirty(cx)
            && !self.is_clearing_existing_note(cx)
        {
            self.schedule_autosave(cx);
        }
        cx.notify();
    }

    fn replay_pending_action(
        &mut self,
        action: PendingAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PendingAction::Select { id, effect } => {
                self.select_note_with_effect(id, effect, Some(window), cx);
            }
            PendingAction::New => self.new_note(window, cx),
            PendingAction::Reload => {
                let followup = self
                    .pending_reload_followup
                    .take()
                    .unwrap_or(ReloadFollowup::None);
                self.reload_notes_with_followup(cx, followup);
            }
            PendingAction::Close => self.request_close(window, cx),
            PendingAction::Delete { id } => self.start_delete(id, cx),
            PendingAction::Restore { id } => self.start_restore(id, cx),
            PendingAction::Pin { id } => self.start_toggle_pin(id, cx),
            PendingAction::Save => self.save_current(window, cx),
        }
    }

    fn persist_error_text(&self, error: &str) -> String {
        if self.target.is_local()
            || matches!(error, "empty_content" | "content_too_large" | "not_found")
        {
            persist_error_message(error)
        } else {
            rust_i18n::t!("note.remote.save_failed", error = error).to_string()
        }
    }

    fn fail_write(
        &mut self,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        kind: WriteKind,
    ) {
        let pending = self.pending_action.take();
        self.pending_reload_followup = None;
        match kind {
            WriteKind::Save => {
                log::warn!("note persist failed: {error}");
                if let Some(PendingAction::Close) = pending
                    && error == "not_found"
                {
                    log::warn!(
                        "closing note window: draft has nowhere to go (target note was deleted)"
                    );
                    window.remove_window();
                    return;
                }
                self.persist_error = Some(self.persist_error_text(&error));
                self.persist_error_code = Some(error);
            }
            WriteKind::Delete(id) => {
                log::warn!("note delete failed: {error}");
                self.list_error = Some(text("note.error.delete_failed"));
                self.list_error_retry = ListErrorRetry::Delete(id);
            }
            WriteKind::Restore(id) => {
                log::warn!("note restore failed: {error}");
                if error == "not_found" {
                    self.pending_restore_id = None;
                    self.list_error = Some(text("note.error.undo_failed"));
                    self.list_error_retry = ListErrorRetry::Reload;
                } else {
                    // 可重试失败：保留撤销目标与列表状态，横幅重试恢复同一笔记。
                    self.pending_restore_id = Some(id);
                    self.list_error = Some(self.restore_error_text(&error));
                    self.list_error_retry = ListErrorRetry::Restore(id);
                }
            }
            WriteKind::Pin { id, pinned } => {
                log::warn!("note pin failed: {error}");
                self.list_error = Some(self.pin_error_text(&error));
                self.list_error_retry = ListErrorRetry::Pin { id, pinned };
            }
        }
        cx.notify();
    }

    fn restore_error_text(&self, error: &str) -> String {
        if self.target.is_local() {
            rust_i18n::t!("note.error.restore_failed", error = error).to_string()
        } else {
            rust_i18n::t!("note.remote.restore_failed", error = error).to_string()
        }
    }

    fn pin_error_text(&self, error: &str) -> String {
        if error == "not_found" {
            return text("note.error.note_deleted");
        }
        if self.target.is_local() {
            rust_i18n::t!("note.error.pin_failed", error = error).to_string()
        } else {
            rust_i18n::t!("note.remote.pin_failed", error = error).to_string()
        }
    }

    /// 列表错误横幅的 Retry 动作：按最近失败原因重试恢复/置顶或重载列表。
    pub(super) fn retry_list_error(&mut self, cx: &mut Context<Self>) {
        match self.list_error_retry.clone() {
            ListErrorRetry::Reload => self.reload_notes(cx),
            ListErrorRetry::Delete(id) => self.start_delete(id, cx),
            ListErrorRetry::Restore(id) => self.start_restore(id, cx),
            ListErrorRetry::Pin { id, pinned } => self.start_toggle_pin_value(id, pinned, cx),
        }
    }

    // ---- 新建 / 删除 / 恢复 / 置顶 / 关窗 ----

    pub(super) fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_stale_empty_error(cx);
        if self.write_in_flight.is_some() || self.needs_persist_before_navigation(cx) {
            self.pending_action = Some(PendingAction::New);
            if self.write_in_flight.is_none() {
                self.start_save(cx);
            }
            cx.notify();
            return;
        }
        self.clear_editor_for_new_note(cx);
        self.start_list_query(cx, ListPurpose::RefreshOnly);
        window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn clear_editor_for_new_note(&mut self, cx: &mut Context<Self>) {
        self.pending_delete_id = None;
        self.pending_restore_id = None;
        self.selected_id = None;
        self.reset_find(cx);
        self.content_state
            .update(cx, |state, cx| state.set_value_simple("", cx));
        self.snapshot_loaded(cx);
        self.preview = false;
    }

    pub(super) fn delete_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_id else {
            return;
        };
        if self.pending_delete_id != Some(id) {
            self.pending_delete_id = Some(id);
            cx.notify();
            return;
        }
        self.pending_delete_id = None;
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Delete { id });
            cx.notify();
            return;
        }
        if self.backend.is_none() {
            self.apply_delete_local_without_backend(window, cx);
            return;
        }
        self.start_delete(id, cx);
    }

    /// 无库（测试）路径：旧实现跳过存储删除，清空编辑器后按当前列表重载。
    fn apply_delete_local_without_backend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_id = None;
        self.reset_find(cx);
        self.content_state
            .update(cx, |state, cx| state.set_value_simple("", cx));
        self.snapshot_loaded(cx);
        self.reload_notes_with_followup(cx, ReloadFollowup::None);
        if !self.notes.is_empty() {
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn start_delete(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Delete { id });
            cx.notify();
            return;
        }
        self.write_in_flight = Some(InFlightWrite {
            kind: WriteKind::Delete(id),
            raw: None,
        });
        cx.notify();
        self.spawn_backend(
            cx,
            backend,
            move |backend| backend.delete(id),
            move |this, window, cx, result| {
                let Some(inflight) = this.write_in_flight.take() else {
                    return;
                };
                debug_assert_eq!(inflight.kind, WriteKind::Delete(id));
                match result {
                    Ok(()) => this.finish_delete(id, window, cx),
                    Err(error) if error == "not_found" => this.finish_delete(id, window, cx),
                    Err(error) => this.fail_write(error, window, cx, WriteKind::Delete(id)),
                }
            },
        );
    }

    fn finish_delete(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        // 存储层是软删：留一个撤销入口，只保留一层。
        self.pending_restore_id = Some(id);
        self.pending_delete_id = None;
        self.selected_id = None;
        self.reset_find(cx);
        self.content_state
            .update(cx, |state, cx| state.set_value_simple("", cx));
        self.snapshot_loaded(cx);
        self.notes.retain(|note| note.id != id);
        self.char_counts.remove(&id);
        self.notes_version = self.notes_version.wrapping_add(1);
        self.reconcile_selection_after_reload(cx);
        self.start_list_query(cx, ListPurpose::RefreshOnly);
        let pending = self.pending_action.take();
        if let Some(action) = pending {
            self.replay_pending_action(action, window, cx);
        } else if !self.notes.is_empty() {
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        }
        if self.backend.is_some()
            && self.write_in_flight.is_none()
            && self.is_dirty(cx)
            && !self.is_clearing_existing_note(cx)
        {
            self.schedule_autosave(cx);
        }
        cx.notify();
    }

    pub(super) fn undo_delete(&mut self, id: i64, _window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.is_none() {
            return;
        }
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Restore { id });
            cx.notify();
            return;
        }
        self.start_restore(id, cx);
    }

    fn start_restore(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Restore { id });
            cx.notify();
            return;
        }
        self.write_in_flight = Some(InFlightWrite {
            kind: WriteKind::Restore(id),
            raw: None,
        });
        cx.notify();
        self.spawn_backend(
            cx,
            backend,
            move |backend| backend.restore(id),
            move |this, window, cx, result| {
                let Some(inflight) = this.write_in_flight.take() else {
                    return;
                };
                debug_assert_eq!(inflight.kind, WriteKind::Restore(id));
                match result {
                    Ok(()) => {
                        this.pending_restore_id = None;
                        this.list_error = None;
                        this.list_error_retry = ListErrorRetry::Reload;
                        this.notes_version = this.notes_version.wrapping_add(1);
                        if let Some(action) = this.pending_action.take() {
                            this.pending_reload_followup = None;
                            this.start_list_query(cx, ListPurpose::RefreshOnly);
                            this.replay_pending_action(action, window, cx);
                            if this.backend.is_some()
                                && this.write_in_flight.is_none()
                                && this.is_dirty(cx)
                                && !this.is_clearing_existing_note(cx)
                            {
                                this.schedule_autosave(cx);
                            }
                        } else {
                            this.reload_notes_with_followup(
                                cx,
                                ReloadFollowup::RestoreSelect { id },
                            );
                        }
                        cx.notify();
                    }
                    Err(error) => this.fail_write(error, window, cx, WriteKind::Restore(id)),
                }
            },
        );
    }

    pub(super) fn toggle_pin(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(pinned) = self
            .notes
            .iter()
            .find(|note| note.id == id)
            .map(|note| note.pinned)
        else {
            return;
        };
        if self.backend.is_none() {
            return;
        }
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Pin { id });
            cx.notify();
            return;
        }
        self.start_toggle_pin_value(id, !pinned, cx);
    }

    fn start_toggle_pin(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(pinned) = self
            .notes
            .iter()
            .find(|note| note.id == id)
            .map(|note| note.pinned)
        else {
            return;
        };
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Pin { id });
            cx.notify();
            return;
        }
        self.start_toggle_pin_value(id, !pinned, cx);
    }

    fn start_toggle_pin_value(&mut self, id: i64, pinned: bool, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else {
            return;
        };
        self.write_in_flight = Some(InFlightWrite {
            kind: WriteKind::Pin { id, pinned },
            raw: None,
        });
        cx.notify();
        self.spawn_backend(
            cx,
            backend,
            move |backend| backend.set_pinned(id, pinned),
            move |this, window, cx, result| {
                let Some(inflight) = this.write_in_flight.take() else {
                    return;
                };
                debug_assert_eq!(inflight.kind, WriteKind::Pin { id, pinned });
                match result {
                    Ok(()) => {
                        if let Some(note) = this.notes.iter_mut().find(|note| note.id == id) {
                            note.pinned = pinned;
                        }
                        if matches!(
                            this.list_error_retry,
                            ListErrorRetry::Pin {
                                id: retry_id,
                                pinned: retry_pinned,
                            } if retry_id == id && retry_pinned == pinned
                        ) {
                            this.list_error = None;
                            this.list_error_retry = ListErrorRetry::Reload;
                        }
                        this.notes_version = this.notes_version.wrapping_add(1);
                        this.finish_write_success(window, cx, None);
                    }
                    Err(error) => this.fail_write(error, window, cx, WriteKind::Pin { id, pinned }),
                }
            },
        );
    }

    fn prepare_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_dirty(cx) && self.backend.is_none() {
            self.persist_error = Some(text("note.error.store_unavailable"));
            cx.notify();
            return false;
        }
        if self.write_in_flight.is_some() {
            self.pending_action = Some(PendingAction::Close);
            cx.notify();
            return false;
        }
        if self.needs_persist_before_navigation(cx) {
            self.pending_action = Some(PendingAction::Close);
            self.start_save(cx);
            cx.notify();
            return false;
        }
        if self.persist_error_code.as_deref() == Some("not_found") {
            log::warn!("closing note window: draft has nowhere to go (target note was deleted)");
        }
        true
    }

    /// 系统标题栏关闭按钮的拦截判定：返回 true 才允许平台直接关窗；
    /// 否则把关闭意图排队/先保存，由保存完成后的 `request_close` 落地。
    pub(super) fn should_close_window(&mut self, cx: &mut Context<Self>) -> bool {
        self.prepare_close(cx)
    }

    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prepare_close(cx) {
            window.remove_window();
        }
    }

    pub(super) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview = !self.preview;
        if self.preview {
            if self.find_open {
                self.reset_find(cx);
            }
        } else {
            window.focus(&self.content_state.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(super) fn reload_notes(&mut self, cx: &mut Context<Self>) {
        self.reload_notes_with_followup(cx, ReloadFollowup::None);
    }

    fn reload_notes_with_followup(&mut self, cx: &mut Context<Self>, followup: ReloadFollowup) {
        self.clear_stale_empty_error(cx);
        if self.write_in_flight.is_some() {
            self.pending_reload_followup = Some(followup);
            self.pending_action = Some(PendingAction::Reload);
            cx.notify();
            return;
        }
        if self.needs_persist_before_navigation(cx) {
            self.pending_reload_followup = Some(followup);
            self.pending_action = Some(PendingAction::Reload);
            self.start_save(cx);
            return;
        }
        self.start_list_query(cx, ListPurpose::Reload(followup));
    }
}
