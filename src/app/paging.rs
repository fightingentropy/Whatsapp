//! Host side of the Blood history pager. Model ownership, clocks and backend
//! commands stay here. Only scalar facts and temporary row tokens cross the ABI.
use super::{App, ChatId, Command, Conversation, Instant, LinkStatus, Message};
use crate::desktop_text::current;

mod merge;
#[cfg(any(not(blood_text), feature = "demo", test))]
mod standalone;
#[cfg(any(test, feature = "demo"))]
mod verify;

#[repr(u32)]
#[derive(Clone, Copy, Debug)]
enum Op {
    Visit,
    Older,
    Phone,
    Jump,
    Admit,
    Settle,
    Failed,
    Answered,
    Replace,
    Evict,
    Reopen,
    Sync,
}

type State = [u64; 10];
const FIRST: u32 = 1;
const PREVIOUS: u32 = 2;
const TRY_PHONE: u32 = 4;
const FETCH: u32 = 8;
const JUMP: u32 = 16;
const GAP: u32 = 32;
const FOLLOW: u32 = 64;
const ACCEPT: u32 = 128;
const REPLACE: u32 = 256;
const REFRESH: u32 = 512;

fn step(op: Op, facts: u32, elapsed: u64, state: &mut State) -> u32 {
    if let Some(engine) = current() {
        #[cfg(feature = "demo")]
        let mut expected = *state;
        let actions = (engine.page)(op as u32, facts, elapsed, state.as_mut_ptr(), state.len());
        #[cfg(feature = "demo")]
        {
            let result = standalone::step(op, facts, elapsed, &mut expected);
            assert_eq!(
                (actions, *state),
                (result, expected),
                "history {op:?} facts {facts}"
            );
        }
        return actions;
    }
    #[cfg(any(not(blood_text), feature = "demo", test))]
    return standalone::step(op, facts, elapsed, state);
    #[cfg(all(blood_text, not(any(feature = "demo", test))))]
    unreachable!("desktop paging engine missing")
}

impl Conversation {
    fn page(&mut self, op: Op, facts: u32) -> u32 {
        let mut state = [
            self.complete as u64,
            self.loading_older as u64,
            self.requested as u64,
            self.loading_initial as u64,
            self.fetching_phone as u64,
            self.phone_exhausted as u64,
            self.phone_delivered as u64,
            self.replace_on_first_page as u64,
            self.fill_gap_to.is_some() as u64,
            u64::from(self.phone_misses),
        ];
        let elapsed = match op {
            Op::Phone => self
                .phone_answered
                .map_or(u64::MAX, |t| t.elapsed().as_secs()),
            _ => 0,
        };
        let actions = step(op, facts, elapsed, &mut state);
        self.complete = state[0] != 0;
        self.loading_older = state[1] != 0;
        self.requested = state[2] != 0;
        self.loading_initial = state[3] != 0;
        self.fetching_phone = state[4] != 0;
        self.phone_exhausted = state[5] != 0;
        self.phone_delivered = state[6] != 0;
        self.replace_on_first_page = state[7] != 0;
        if state[8] == 0 {
            self.fill_gap_to = None;
        }
        self.phone_misses = state[9] as u32;
        actions
    }

    pub(super) fn page_failed(&mut self, initial: bool) {
        self.page(Op::Failed, initial.into());
    }
    pub(super) fn phone_answered(&mut self, more: bool) {
        self.phone_answered = Some(Instant::now());
        self.page(Op::Answered, more.into());
    }
    pub(super) fn replace_history(&mut self) {
        self.page(Op::Replace, 0);
    }
    pub(super) fn evict_history(&mut self) {
        self.page(Op::Evict, 0);
    }
    pub(super) fn sync_history(&mut self, before: bool, after: bool) {
        self.page(Op::Sync, u32::from(before) | (u32::from(after) << 1));
    }
}

impl App {
    pub(super) fn ensure_loaded(&mut self, chat: &str) {
        self.conversations_dirty = true;
        let conversation = self.conversations.entry(chat.to_owned()).or_default();
        conversation.last_viewed = Some(Instant::now());
        conversation.cached_bytes = None;
        let actions = conversation.page(Op::Visit, 0);
        self.run_page(chat, actions, None);
    }

    pub fn load_older(&mut self, chat: &str) {
        if let Some(c) = self.conversations.get_mut(chat) {
            let actions = c.page(Op::Older, u32::from(!c.messages.is_empty()));
            self.run_page(chat, actions, None);
        }
    }

    pub(super) fn retry_empty(&mut self, chat: &str) {
        if let Some(c) = self.conversations.get_mut(chat) {
            let actions = c.page(Op::Reopen, u32::from(!c.messages.is_empty()));
            self.run_page(chat, actions, None);
        }
    }

    /// Ask for older phone history if the current link and backoff permit.
    pub fn fetch_older(&mut self, chat: &str) {
        let local = self.chat(chat).is_some_and(|known| known.started_here);
        let connected = matches!(self.link, LinkStatus::Connected);
        if let Some(c) = self.conversations.get_mut(chat) {
            let actions = c.page(Op::Phone, u32::from(local) | (u32::from(connected) << 1));
            if actions & FETCH != 0 {
                self.scroll_anchor = c.messages.first().map(|row| row.id.clone());
                self.backend.send(Command::FetchOlder(chat.to_owned()));
            }
        }
    }

    pub(super) fn load_toward(&mut self, chat: ChatId, id: String) {
        let c = self.conversations.entry(chat.clone()).or_default();
        let facts = u32::from(!c.messages.is_empty()) | (u32::from(c.message(&id).is_none()) << 1);
        self.scroll_anchor = Some(id);
        let actions = c.page(Op::Jump, facts);
        self.run_page(&chat, actions, None);
    }

    pub(super) fn receive_page(
        &mut self,
        chat: ChatId,
        messages: Vec<Message>,
        older: bool,
        complete: bool,
        requested: bool,
    ) {
        let open = self.open_chat.as_ref() == Some(&chat);
        let searching = self.chat_search.chat.as_ref() == Some(&chat);
        let mut slot = self.conversations.get_mut(&chat);
        let facts = u32::from(open)
            | (u32::from(older) << 1)
            | (u32::from(requested) << 2)
            | (u32::from(complete) << 3)
            | (u32::from(self.at_bottom) << 4)
            | (u32::from(searching) << 5)
            | (u32::from(slot.is_some()) << 6)
            | (u32::from(!messages.is_empty()) << 7);
        let admit = match slot.as_deref_mut() {
            Some(c) => c.page(Op::Admit, facts),
            None => step(Op::Admit, facts, 0, &mut [0; 10]),
        };
        if admit & REFRESH != 0 {
            self.chat_search.refresh();
        }
        if admit & ACCEPT == 0 {
            return;
        }
        let c = slot.expect("admitted history has a resident conversation");
        let boundary = messages.first().map(|m| (m.timestamp, m.id.clone()));
        let pins = if open {
            [self.reply_to.as_deref(), self.editing.as_deref()]
        } else {
            [None, None]
        };
        let changes = c.merge_rows(
            messages,
            older,
            admit & REPLACE != 0,
            pins,
            self.scroll_anchor.as_deref(),
        );
        let actions = c.page(Op::Settle, facts | changes);
        self.run_page(&chat, actions, boundary);
    }

    // Preserve separate cursors: a gap advances from the start of the
    // arriving page, while a jump starts at the oldest resident message.
    fn run_page(&mut self, chat: &str, actions: u32, boundary: Option<(i64, String)>) {
        if actions == 0 {
            return;
        }
        if actions & FOLLOW != 0 {
            self.scroll_to_bottom = true;
        }
        if actions & FIRST != 0 {
            self.backend.send(Command::LoadChat {
                chat: chat.to_owned(),
                before: None,
            });
        }
        if actions & GAP != 0 {
            let id = self.conversations[chat]
                .fill_gap_to
                .clone()
                .expect("gap target");
            self.backend.send(Command::LoadUntil {
                chat: chat.to_owned(),
                id,
                before: boundary.expect("page boundary"),
            });
        }
        if actions & (JUMP | PREVIOUS) != 0 {
            let oldest = &self.conversations[chat].messages[0];
            let before = (oldest.timestamp, oldest.id.clone());
            if actions & JUMP != 0 {
                let id = self.scroll_anchor.clone().expect("jump target");
                self.backend.send(Command::LoadUntil {
                    chat: chat.to_owned(),
                    id,
                    before,
                });
            } else {
                self.scroll_anchor = Some(oldest.id.clone());
                self.backend.send(Command::LoadChat {
                    chat: chat.to_owned(),
                    before: Some(before),
                });
            }
        }
        if actions & TRY_PHONE != 0 {
            self.fetch_older(chat);
        }
    }
}
