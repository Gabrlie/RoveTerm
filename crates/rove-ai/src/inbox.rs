//! Dual-queue prompt inbox for mid-turn steering and post-turn follow-up queuing.
//!
//! Inspired by the `pi-agent-core` / `deepseek-harness` dual-loop inbox design:
//! - [`DeliveryMode::Steer`] messages are claimed at the next safe step/tool boundary (or while
//!   streaming text before any tool runs) to redirect the active turn without tearing down the
//!   session or killing in-flight remote mutations.
//! - [`DeliveryMode::Queue`] messages wait in FIFO order until the active turn completes
//!   (`end_turn`) and then start the next turn automatically.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

/// Maximum pending prompts allowed per session inbox.
pub const MAX_PENDING_PROMPTS: usize = 20;

/// How a prompt submitted while an agent is busy should be delivered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    /// Redirect the active turn at the next safe boundary.
    Steer,
    /// Wait until the active turn completes, then run in FIFO order.
    #[default]
    Queue,
}

/// One pending prompt waiting in an agent session's inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    pub id: String,
    pub text: String,
    pub mode: DeliveryMode,
    pub created_at: i64,
}

type QueueObserver = Arc<dyn Fn(Vec<QueuedPrompt>) + Send + Sync>;

/// Thread-safe steering + follow-up prompt inbox shared by an AI session and its backend.
#[derive(Default)]
pub struct PromptInbox {
    items: Mutex<Vec<QueuedPrompt>>,
    next_id: AtomicU64,
    steer_notify: Notify,
    observer: OnceLock<QueueObserver>,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

impl PromptInbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attaches a callback invoked whenever the pending queue changes.
    pub fn set_observer(&self, observer: QueueObserver) {
        let _ = self.observer.set(observer);
    }

    fn emit(&self, snapshot: Vec<QueuedPrompt>) {
        if let Some(observer) = self.observer.get() {
            observer(snapshot);
        }
    }

    fn lock_items(&self) -> std::sync::MutexGuard<'_, Vec<QueuedPrompt>> {
        self.items
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Adds a prompt to the inbox with `mode`.
    pub fn enqueue(&self, text: String, mode: DeliveryMode) -> Result<QueuedPrompt, &'static str> {
        if text.trim().is_empty() {
            return Err("the queued message is empty");
        }
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let item = QueuedPrompt {
            id: format!("q-{seq}"),
            text,
            mode,
            created_at: now_millis(),
        };
        let snapshot = {
            let mut items = self.lock_items();
            if items.len() >= MAX_PENDING_PROMPTS {
                return Err("the prompt queue is full");
            }
            items.push(item.clone());
            items.clone()
        };
        if mode == DeliveryMode::Steer {
            self.steer_notify.notify_waiters();
        }
        self.emit(snapshot);
        Ok(item)
    }

    /// Removes one pending prompt by `id`.
    pub fn remove(&self, id: &str) -> Option<QueuedPrompt> {
        let (removed, snapshot) = {
            let mut items = self.lock_items();
            let pos = items.iter().position(|item| item.id == id)?;
            let removed = items.remove(pos);
            (removed, items.clone())
        };
        self.emit(snapshot);
        Some(removed)
    }

    /// Promotes a queued follow-up item to [`DeliveryMode::Steer`] so it redirects the active turn.
    pub fn promote_to_steer(&self, id: &str) -> Option<QueuedPrompt> {
        let (updated, snapshot) = {
            let mut items = self.lock_items();
            let item = items.iter_mut().find(|item| item.id == id)?;
            item.mode = DeliveryMode::Steer;
            (item.clone(), items.clone())
        };
        self.steer_notify.notify_waiters();
        self.emit(snapshot);
        Some(updated)
    }

    /// Updates the text of a pending prompt.
    pub fn update_text(&self, id: &str, text: String) -> Result<Option<QueuedPrompt>, &'static str> {
        if text.trim().is_empty() {
            return Err("the queued message is empty");
        }
        let (updated, snapshot) = {
            let mut items = self.lock_items();
            let Some(item) = items.iter_mut().find(|item| item.id == id) else {
                return Ok(None);
            };
            item.text = text;
            (item.clone(), items.clone())
        };
        self.emit(snapshot);
        Ok(Some(updated))
    }

    /// Whether at least one steering message is waiting.
    pub fn has_steering(&self) -> bool {
        self.lock_items()
            .iter()
            .any(|item| item.mode == DeliveryMode::Steer)
    }

    /// Claims all pending steering messages in FIFO order.
    pub fn drain_steering(&self) -> Vec<QueuedPrompt> {
        let (claimed, snapshot) = {
            let mut items = self.lock_items();
            let mut claimed = Vec::new();
            let mut rest = Vec::with_capacity(items.len());
            for item in items.drain(..) {
                if item.mode == DeliveryMode::Steer {
                    claimed.push(item);
                } else {
                    rest.push(item);
                }
            }
            *items = rest;
            (claimed, items.clone())
        };
        if !claimed.is_empty() {
            self.emit(snapshot);
        }
        claimed
    }

    /// Claims the next pending message after a turn finishes (steering items take precedence over
    /// queued follow-ups if any arrived right as the turn ended).
    pub fn pop_next(&self) -> Option<QueuedPrompt> {
        let (claimed, snapshot) = {
            let mut items = self.lock_items();
            let pos = items
                .iter()
                .position(|item| item.mode == DeliveryMode::Steer)
                .or_else(|| (!items.is_empty()).then_some(0))?;
            let claimed = items.remove(pos);
            (claimed, items.clone())
        };
        self.emit(snapshot);
        Some(claimed)
    }

    /// Current snapshot of pending prompts.
    pub fn snapshot(&self) -> Vec<QueuedPrompt> {
        self.lock_items().clone()
    }

    /// Async notification triggered whenever a steering prompt arrives or is promoted.
    pub fn steer_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.steer_notify.notified()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_steering_and_fifo_queue_and_supports_promotion_and_edits() {
        let inbox = PromptInbox::new();
        let q1 = inbox
            .enqueue("follow up 1".into(), DeliveryMode::Queue)
            .unwrap();
        let s1 = inbox
            .enqueue("redirect now".into(), DeliveryMode::Steer)
            .unwrap();
        let q2 = inbox
            .enqueue("follow up 2".into(), DeliveryMode::Queue)
            .unwrap();

        assert!(inbox.has_steering());
        let steered = inbox.drain_steering();
        assert_eq!(steered.len(), 1);
        assert_eq!(steered[0].id, s1.id);
        assert!(!inbox.has_steering());

        inbox
            .update_text(&q2.id, "urgent redirect".into())
            .unwrap()
            .unwrap();
        inbox.promote_to_steer(&q2.id).unwrap();
        assert!(inbox.has_steering());

        let next = inbox.pop_next().unwrap();
        assert_eq!(next.id, q2.id);
        assert_eq!(next.text, "urgent redirect");
        assert_eq!(next.mode, DeliveryMode::Steer);

        let last = inbox.pop_next().unwrap();
        assert_eq!(last.id, q1.id);
        assert_eq!(last.mode, DeliveryMode::Queue);
        assert!(inbox.pop_next().is_none());
    }

    #[test]
    fn enforces_queue_capacity_and_removes_items() {
        let inbox = PromptInbox::new();
        let mut first_id = String::new();
        for i in 0..MAX_PENDING_PROMPTS {
            let item = inbox
                .enqueue(format!("msg {i}"), DeliveryMode::Queue)
                .unwrap();
            if i == 0 {
                first_id = item.id;
            }
        }
        assert!(inbox.enqueue("overflow".into(), DeliveryMode::Queue).is_err());
        assert!(inbox.remove(&first_id).is_some());
        assert!(inbox.enqueue("fits now".into(), DeliveryMode::Queue).is_ok());
        assert_eq!(inbox.snapshot().len(), MAX_PENDING_PROMPTS);
    }
}
