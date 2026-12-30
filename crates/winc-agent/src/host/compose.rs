//! 草稿、路径与排队消息按任务保存。只有本次进程里明确提交的队列才能自动推进。
use super::*;
use crate::{acp::StopReason, engine::Change};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SendIntent {
    Submit,
    Queue,
    Steer,
    SendNow,
}

/// 同一份只读投影用于按钮、占位符和提交，草稿仍由 Tab 持有。
pub(super) struct ComposerState {
    pub primary: Option<SendIntent>,
    pub alternate: Option<SendIntent>,
    pub has_draft: bool,
}
impl Tab {
    pub(super) fn message(&self, edit: bool) -> Option<String> {
        if edit {
            self.edit.as_ref().map(|(_, v)| v.clone())
        } else {
            Some(self.prompt())
        }
    }
    pub(super) fn composer_state(&self, task: &Task) -> ComposerState {
        use SendIntent::*;
        let has_draft = self.edit.as_ref().map_or_else(
            || !self.draft.trim().is_empty() || self.has_images(),
            |(_, s)| !s.trim().is_empty(),
        );
        let (primary, alternate) = if task.archived
            || task.elsewhere
            || task.state == State::Cancelling
            || task.timeline.pending()
            || self.steering.is_some()
        {
            (None, None)
        } else if task.state == State::Running && task.turn.is_some() {
            if task.capabilities().steering && !self.queue_first {
                (Some(Steer), Some(Queue))
            } else {
                (
                    Some(Queue),
                    Some(if task.capabilities().steering {
                        Steer
                    } else {
                        SendNow
                    }),
                )
            }
        } else if task.turn.is_some() || !self.queue.is_empty() {
            (Some(Queue), None)
        } else if task.state == State::Starting {
            (None, None)
        } else {
            (Some(Submit), None)
        };
        ComposerState {
            primary,
            alternate,
            has_draft,
        }
    }

    pub(super) fn can_rewind(&self, task: &Task) -> bool {
        !task.archived
            && !task.elsewhere
            && task.turn.is_none()
            && matches!(task.state, State::Ready | State::Failed { .. })
            && self.queue.is_empty()
            && self.edit.is_none()
    }

    pub(super) fn load(task: &Task, data: Option<Json>, width: u64) -> Self {
        let mut t = Self {
            task: task.id.clone(),
            width,
            ..Self::default()
        };
        if let Some(data) = data {
            t.draft = text(&data, "text").unwrap_or_default().into();
            // 旧草稿将路径单独保存在 paths 数组里。
            for path in list(&data, "paths")
                .iter()
                .filter_map(Json::as_str)
                .take(32)
            {
                t.append_path(path);
            }
            t.queue = list(&data, "queue")
                .iter()
                .filter_map(Json::as_str)
                .take(10)
                .map(|v| (crate::store::fresh_id(), v.to_owned()))
                .collect();
            t.paused = !t.queue.is_empty();
        }
        t
    }

    fn persist(&self, r: &Runner) -> bool {
        if self.draft.is_empty() && self.queue.is_empty() {
            return r.persist_draft(&self.task, None);
        }
        let data = obj([
            ("text", s(without_image_chips(&self.draft))),
            ("queue", arr(self.queue.iter().map(|(_, v)| s(v)).collect())),
        ]);
        r.persist_draft(&self.task, Some(&data))
    }

    pub(super) fn changed(&mut self) {
        self.save_at.get_or_insert_with(Instant::now);
    }

    pub(super) fn search(&mut self, root: &Path) -> bool {
        let was = self.lookup.cursor.is_some() || self.command_cursor.is_some();
        self.command_cursor = self
            .draft
            .strip_prefix('/')
            .filter(|q| !q.contains(['/', '@']) && !q.contains(char::is_whitespace))
            .map(|_| 0);
        self.mentions.clear();
        self.references.clear();
        self.lookup
            .update(root, &self.draft[..self.draft.len() - self.suffix]);
        self.changed();
        if self.lookup.busy || self.command_cursor.is_some() {
            self.usage_open = false;
        }
        was || self.lookup.busy || self.command_cursor.is_some()
    }

    /// 只取草稿开头的指令，参数和正文里的斜杠仍是普通文字。
    pub(super) fn command_token(draft: &str) -> Option<&str> {
        draft.strip_prefix('/')?;
        draft.split(char::is_whitespace).next()
    }

    pub(super) fn arguments<'a>(&self, task: &'a Task) -> Vec<&'a str> {
        let Some((name, prefix)) = self.draft.strip_prefix('/').and_then(|s| s.split_once(' '))
        else {
            return Vec::new();
        };
        task.commands
            .iter()
            .filter(|c| c.name == name)
            .flat_map(|cmd| &cmd.arguments)
            .filter(|v| v.starts_with(prefix) && v.as_str() != prefix)
            .map(String::as_str)
            .collect()
    }

    pub(super) fn command_chip(&self, task: &Task) -> Option<&str> {
        let token = Self::command_token(&self.draft)?;
        task.commands
            .iter()
            .any(|cmd| cmd.name == token[1..])
            .then_some(token)
    }

    pub(super) fn commands<'a>(&self, task: &'a Task) -> Vec<&'a crate::acp::SlashCommand> {
        let Some(query) = self
            .draft
            .strip_prefix('/')
            .filter(|_| self.command_cursor.is_some())
        else {
            return Vec::new();
        };
        let query = query.to_lowercase();
        task.commands
            .iter()
            .filter(|cmd| cmd.name.to_lowercase().starts_with(&query))
            .take(search::PAGE)
            .collect()
    }

    pub(super) fn append_path(&mut self, path: &str) {
        let token = format!("@\"{path}\"");
        if path.is_empty()
            || path.contains(char::is_control)
            || path.contains('"')
            || self.draft.contains(&token)
            || winc_config::plugin::path_chips(&self.draft).count() >= 32
            || self.draft.chars().count() + token.chars().count() + 1 > 10_000
        {
            return;
        }
        if !self.draft.is_empty() && !self.draft.ends_with(char::is_whitespace) {
            self.draft.push(' ');
        }
        self.draft.push_str(&token);
    }

    pub(super) fn append_image(&mut self, image: Json, caret: Option<usize>) {
        let id = self.images.len() + 1;
        let token = format!("[Image #{id}]");
        if self.draft.chars().count() + token.chars().count() + 1 > 10_000 {
            return;
        }
        let at = caret
            .filter(|at| *at <= self.draft.len() && self.draft.is_char_boundary(*at))
            .unwrap_or(self.draft.len());
        let before_space = at > 0 && !self.draft[..at].ends_with(char::is_whitespace);
        let after_space =
            at < self.draft.len() && !self.draft[at..].starts_with(char::is_whitespace);
        let insertion = if before_space && after_space {
            format!(" {token} ")
        } else if before_space {
            format!(" {token}")
        } else if after_space {
            format!("{token} ")
        } else {
            token
        };
        self.draft.insert_str(at, &insertion);
        self.images.push(Some(image));
    }

    pub(super) fn clear_images(&mut self) {
        let mut draft = self.draft.clone();
        for span in winc_config::plugin::image_chips(&draft)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            draft.replace_range(span, "");
        }
        self.draft = draft;
        self.images.clear();
    }

    pub(super) fn prune_images(&mut self) {
        let used = winc_config::plugin::image_chips(&self.draft)
            .filter_map(|span| {
                self.draft[span]
                    .strip_prefix("[Image #")?
                    .strip_suffix(']')?
                    .parse::<usize>()
                    .ok()
            })
            .collect::<std::collections::BTreeSet<_>>();
        for (i, image) in self.images.iter_mut().enumerate() {
            if !used.contains(&(i + 1)) {
                *image = None;
            }
        }
    }

    pub(super) fn has_images(&self) -> bool {
        self.images.iter().any(Option::is_some)
    }

    fn prompt(&self) -> String {
        let mut body = String::new();
        let mut start = 0;
        let mut spans: Vec<_> = winc_config::plugin::path_chips(&self.draft).collect();
        spans.extend(winc_config::plugin::image_chips(&self.draft));
        spans.sort_by_key(|span| span.start);
        for span in spans {
            body.push_str(&self.draft[start..span.start]);
            if self.draft[span.clone()].starts_with("[Image #") {
                start = span.end;
                continue;
            }
            // 引用紧接后文时保留引号，避免把后面的文字并入路径。
            if span.end < self.draft.len()
                && !self.draft[span.end..].starts_with(char::is_whitespace)
            {
                body.push_str(&self.draft[span.clone()]);
            } else {
                body.push_str(&context::reference(
                    &self.draft[span.start + 2..span.end - 1],
                ));
            }
            start = span.end;
        }
        body.push_str(&self.draft[start..]);
        let count = self.images.iter().filter(|image| image.is_some()).count();
        if count > 0 {
            body.push_str(&format!(" [📎 × {count}]"));
        }
        body
    }
}

fn without_image_chips(text: &str) -> String {
    let mut result = text.to_owned();
    for span in winc_config::plugin::image_chips(text)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        result.replace_range(span, "");
    }
    result
}

impl Host {
    pub(super) fn search_results(&mut self) {
        let mut redraw = Vec::new();
        for (&tab, t) in &mut self.tabs {
            if let Some(hits) = t.lookup.poll() {
                t.mentions = hits;
                if let Some(r) = &self.runner
                    && let Some(task) = r.task(&t.task)
                {
                    t.add_references(task, r, &self.editors, &self.symbols);
                }
                redraw.push(tab);
            }
        }
        for tab in redraw {
            self.render_composer(tab);
        }
    }

    pub(super) fn flush_drafts(&mut self, force: bool) {
        let Some(r) = &self.runner else {
            return;
        };
        let mut failed = false;
        for t in self.tabs.values_mut() {
            if t.save_at
                .is_some_and(|at| force || at.elapsed() >= Duration::from_millis(250))
            {
                failed |= !t.persist(r);
                t.save_at = None;
            }
        }
        if failed {
            self.notify(self.tr(
                "草稿保存失败，请检查缓存目录",
                "Could not save draft. Check the cache folder.",
            ));
        }
    }

    // 所有发送都走同一条路径，每轮独立获取安全撤销基线。
    pub(super) fn deliver(&mut self, tab: u64, body: &str, with_images: bool) -> bool {
        let Some(t) = self.tabs.get_mut(&tab) else {
            return false;
        };
        let Some(r) = &mut self.runner else {
            return false;
        };
        let Some(task) = r.task(&t.task) else {
            return false;
        };
        if task.archived
            || task.elsewhere
            || task.turn.is_some()
            || body.trim().is_empty()
            || self
                .reviews
                .get(&t.task)
                .is_some_and(review::Review::pending)
        {
            return false;
        }
        let baseline = review::Baseline::capture(task);
        if with_images {
            let images = t.images.iter().flatten().cloned().collect::<Vec<_>>();
            if !images.is_empty() {
                r.attach(&t.task, images);
            }
        }
        if r.prompt(&t.task, body).is_err()
            || r.task(&t.task)
                .is_some_and(|task| matches!(task.state, State::Failed { .. }))
        {
            return false;
        }
        self.reviews
            .entry(t.task.clone())
            .or_default()
            .begin(baseline);
        true
    }

    pub(super) fn submit(&mut self, tab: u64, edit: bool, alternate: bool) {
        let Some(t) = self.tabs.get(&tab) else {
            return;
        };
        let Some(task) = self.runner.as_ref().and_then(|r| r.task(&t.task)) else {
            return;
        };
        let state = t.composer_state(task);
        let Some(intent) = state.alternate.filter(|_| alternate).or(state.primary) else {
            return;
        };
        let Some(body) = t
            .message(edit)
            .filter(|v| state.has_draft && !v.trim().is_empty())
        else {
            return;
        };
        let key = t.task.clone();
        if self.runner.as_ref().unwrap().configuring(&key) {
            self.notify(self.tr(
                "正在应用设置，请稍后发送",
                "Applying settings. Try again shortly.",
            ));
            return;
        }
        if !edit && t.has_images() && (intent != SendIntent::Submit || !task.capabilities().images)
        {
            self.notify(self.tr(
                "请在支持图片的空闲会话中发送",
                "Send images in an idle session with image support.",
            ));
            return;
        }
        match intent {
            SendIntent::Queue | SendIntent::SendNow => {
                if t.queue.len() >= 10 {
                    self.notify(self.tr("最多排队 10 条消息", "Queue holds up to 10 messages"));
                    return;
                }
                let t = self.tabs.get_mut(&tab).unwrap();
                let token = crate::store::fresh_id();
                if intent == SendIntent::SendNow {
                    t.queue.push_front((token.clone(), body));
                    t.immediate = Some(token);
                    self.runner.as_mut().unwrap().cancel(&key);
                } else {
                    t.queue.push_back((token, body));
                }
            }
            SendIntent::Steer => {
                if self.runner.as_mut().unwrap().steer(&key, &body) {
                    self.tabs.get_mut(&tab).unwrap().steering = Some((body, edit));
                    self.render_composer(tab);
                } else {
                    self.notify(self.tr("无法追加，输入已保留", "Cannot steer. Draft kept."));
                }
                return;
            }
            SendIntent::Submit => {
                if !self.deliver(tab, &body, !edit) {
                    self.notify(self.tr(
                        "暂时无法发送，已保留输入",
                        "Cannot send yet. Your input is preserved.",
                    ));
                    return;
                }
            }
        }
        self.clear_sent(tab, edit);
        self.render(tab);
    }

    pub(super) fn clear_sent(&mut self, tab: u64, edit: bool) {
        let t = self.tabs.get_mut(&tab).unwrap();
        t.confirm_delete = false;
        t.history_cursor = None;
        t.changed();
        if edit {
            t.edit = None;
            t.refocus = true;
        } else {
            t.options_open = false;
            t.images.clear();
            t.suffix = 0;
            t.command_cursor = None;
            t.mentions.clear();
            t.lookup = Default::default();
            let old = std::mem::take(&mut t.draft);
            t.submitted = Some(old.clone());
            self.replace_prompt(tab, old, String::new());
        }
        self.flush_drafts(true);
    }

    pub(super) fn advance(&mut self, tab: u64, manual: bool) {
        let Some(t) = self.tabs.get(&tab) else {
            return;
        };
        let Some((token, body)) = t.queue.front() else {
            return;
        };
        let Some(task) = self.runner.as_ref().and_then(|r| r.task(&t.task)) else {
            return;
        };
        let immediate = t.immediate.as_ref() == Some(token) && task.state == State::Ready;
        if task.archived
            || task.elsewhere
            || task.timeline.pending()
            || task.turn.is_some()
            || (!manual && !immediate && t.paused)
            || self.runner.as_ref().unwrap().configuring(&t.task)
        {
            return;
        }
        let success = task.state == State::Ready
            && matches!(task.timeline.entries().last(),Some(Entry::End(end)) if end.stop==StopReason::EndTurn);
        let body = body.clone();
        let sent = (manual || immediate || success) && self.deliver(tab, &body, false);
        let t = self.tabs.get_mut(&tab).unwrap();
        t.immediate = None;
        t.paused = !sent || (immediate && t.paused && t.queue.len() > 1);
        if sent {
            t.queue.pop_front();
            t.changed();
            self.flush_drafts(true);
        }
    }

    /// 结束改名。`save` 为假时放弃修改；为真时保存，名称无效时 `force` 为假就留在改名状态让
    /// 用户接着改（回车），为真则保留原来的名称（失焦）。
    pub(super) fn finish_rename(&mut self, tab: u64, save: bool, force: bool) {
        let zh = self.zh;
        let outcome = 'save: {
            let (Some(t), Some(r)) = (self.tabs.get_mut(&tab), self.runner.as_mut()) else {
                break 'save Renamed::Done;
            };
            let Some(typed) = t.rename.take() else {
                break 'save Renamed::Done;
            };
            if !save {
                break 'save Renamed::Done;
            }
            let key = t.task.clone();
            let Some(task) = r.task(&key) else {
                break 'save Renamed::Done;
            };
            let name = typed.trim();
            // 没有改动时不写文件，也不提示：新任务本来就没有名称。
            if name == task.title().unwrap_or_default() {
                break 'save Renamed::Done;
            }
            let problem = if name.is_empty() {
                Some(wording(
                    zh,
                    "名称不能为空，没有保存",
                    "The name can't be empty, so it wasn't saved",
                ))
            } else if name.chars().count() > 120 {
                Some(wording(
                    zh,
                    "名称最多 120 个字符，没有保存",
                    "Names can be at most 120 characters, so it wasn't saved",
                ))
            } else {
                None
            };
            if let Some(problem) = problem {
                // 回车时留在改名状态，输入框和它的焦点都不动。
                t.rename = (!force).then_some(typed);
                break 'save Renamed::Invalid(problem);
            }
            match r.manage(&key, Change::Rename(name.to_owned())) {
                Ok(()) => Renamed::Done,
                Err(_) => Renamed::Failed,
            }
        };
        match outcome {
            Renamed::Invalid(message) => self.notify(message),
            Renamed::Failed => self.notify(self.tr(
                "无法更新任务，请检查标题、占用状态和缓存目录",
                "Cannot update task. Check the title, ownership and cache.",
            )),
            Renamed::Done => {}
        }
        // 名称无效而用户还在改时不重画：输入框留在页面上，焦点和光标不动。
        if force || !matches!(outcome, Renamed::Invalid(_)) {
            self.render(tab);
            self.panel();
        }
    }

    /// 标题旁的操作：点名称开始改名，归档（已归档时恢复）和删除。删除要点两次。
    pub(super) fn manage_task(&mut self, tab: u64, id: &str) {
        let Some(t) = self.tabs.get_mut(&tab) else {
            return;
        };
        let key = t.task.clone();
        let Some(r) = &mut self.runner else {
            return;
        };
        let Some(task) = r.task(&key) else {
            return;
        };
        // 尚未发送第一条消息的任务还没有初始化会话，不提供标题、归档或删除操作。
        if !task.archived
            && task.timeline.entries().is_empty()
            && matches!(task.state, State::Ready)
        {
            return;
        }
        if task.elsewhere
            || task.turn.is_some()
            || self.reviews.get(&key).is_some_and(review::Review::pending)
        {
            return;
        }
        let archived = task.archived;
        // 点名称进入改名：输入框里放着现在的名称，没有起过名时是空的。
        if id == "rename" {
            t.rename
                .get_or_insert_with(|| task.title().unwrap_or_default().to_owned());
            t.confirm_delete = false;
            self.render(tab);
            return;
        }
        let change = match id {
            // 还有待发消息时先处理队列。
            "archive" if t.queue.is_empty() => Change::Archive(!archived),
            "delete" | "delete-cancel" if t.queue.is_empty() => {
                t.confirm_delete = id == "delete";
                self.render(tab);
                return;
            }
            "delete-confirm" if t.confirm_delete && t.queue.is_empty() => Change::Delete,
            _ => return,
        };
        let delete = id == "delete-confirm";
        let result = r.manage(&key, change);
        if delete && r.task(&key).is_none() {
            self.reviews.remove(&key);
            self.tabs.remove(&tab);
            self.draw(
                tab,
                "task",
                vec![pages::label(self.tr(
                    "任务记录已删除，可关闭此标签。",
                    "Task deleted. You can close this tab.",
                ))],
            );
        } else if result.is_ok() {
            t.confirm_delete = false;
            self.render(tab);
        }
        if result.is_err() {
            self.notify(self.tr(
                "无法更新任务，请检查标题、占用状态和缓存目录",
                "Cannot update task. Check the title, ownership and cache.",
            ));
        }
        self.panel();
    }
}

/// 一次改名保存的结果。
enum Renamed {
    /// 没有改动，或已经写入。
    Done,
    /// 名称无效：空或超过 120 个字符，附说明。
    Invalid(&'static str),
    /// 任务此刻不能修改（占用、正在运行或正在撤销），或写入失败。
    Failed,
}

/// 按界面语言取一句话；`zh` 为真时用中文。
fn wording<'a>(zh: bool, zh_text: &'a str, en: &'a str) -> &'a str {
    if zh { zh_text } else { en }
}
