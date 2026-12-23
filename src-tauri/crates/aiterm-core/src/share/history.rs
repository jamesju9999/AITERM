//! 主控端回答觀看端的提問紀錄請求。讀檔在別的執行緒，不擋畫面與按鍵。

use std::sync::Arc;

use tokio::sync::mpsc;

use super::protocol::{ClientMessage, ServerMessage};
use crate::claude_log::{ClaudeLogs, IO_ERROR};

/// 同一條連線最多同時幾筆。
const MAX_IN_FLIGHT: usize = 4;

pub struct HistoryAnswerer {
    logs: Option<Arc<ClaudeLogs>>,
    tab: String,
    in_flight: usize,
    tx: mpsc::UnboundedSender<ServerMessage>,
    rx: mpsc::UnboundedReceiver<ServerMessage>,
}

fn refuse(id: &str, error: &str) -> ServerMessage {
    ServerMessage::HistoryReply { id: id.to_string(), data: None, error: Some(error.to_string()) }
}

/// 沒有控制權就把內容換成拒絕。
pub fn guard(reply: ServerMessage, allowed: bool) -> ServerMessage {
    match &reply {
        ServerMessage::HistoryReply { id, .. } if !allowed => refuse(id, "not_allowed"),
        _ => reply,
    }
}

impl HistoryAnswerer {
    pub fn new(logs: Option<Arc<ClaudeLogs>>, tab: &str) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self { logs, tab: tab.to_string(), in_flight: 0, tx, rx }
    }

    /// 立刻就能回答的（拒絕）直接回傳；其餘之後從 `next` 出來。不是這類請求回 `None`。
    pub fn ask(&mut self, msg: &ClientMessage, allowed: bool) -> Option<ServerMessage> {
        let id = match msg {
            ClientMessage::HistoryList { id, .. } | ClientMessage::HistoryTurn { id, .. } => id.clone(),
            _ => return None,
        };
        if !allowed {
            return Some(refuse(&id, "not_allowed"));
        }
        let Some(logs) = self.logs.clone() else { return Some(refuse(&id, "unsupported")) };
        if self.in_flight >= MAX_IN_FLIGHT {
            return Some(refuse(&id, "busy"));
        }
        self.in_flight += 1;
        let (msg, tab, tx) = (msg.clone(), self.tab.clone(), self.tx.clone());
        tokio::task::spawn_blocking(move || {
            // panic 也要有回覆，否則 `in_flight` 永遠不會歸還。
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &msg {
                ClientMessage::HistoryList { known, .. } => {
                    logs.current_list(&tab, known.as_deref()).map(|l| serde_json::to_value(l).ok())
                }
                ClientMessage::HistoryTurn { log, question, .. } => {
                    logs.current_turn(&tab, log, question).map(|t| serde_json::to_value(t).ok())
                }
                _ => Err(IO_ERROR),
            }))
            .unwrap_or(Err(IO_ERROR));
            let _ = tx.send(match answer {
                Ok(Some(data)) => ServerMessage::HistoryReply { id, data: Some(data), error: None },
                Ok(None) => refuse(&id, IO_ERROR),
                Err(e) => refuse(&id, e),
            });
        });
        None
    }

    /// 下一筆讀好的回答。沒有請求時一直等。可安全取消。
    pub async fn next(&mut self) -> ServerMessage {
        match self.rx.recv().await {
            Some(m) => {
                self.in_flight -= 1;
                m
            }
            // 自己握著 tx，不會發生。
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(id: &str) -> ClientMessage {
        ClientMessage::HistoryList { id: id.into(), known: None }
    }
    fn error(m: &ServerMessage) -> &str {
        match m {
            ServerMessage::HistoryReply { error: Some(e), data: None, .. } => e,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn requests_are_refused_without_control_or_support_and_when_flooded() {
        let logs = Some(Arc::new(ClaudeLogs::default()));
        let mut h = HistoryAnswerer::new(logs, "t");
        assert_eq!(error(&h.ask(&list("1"), false).unwrap()), "not_allowed");
        assert!(h.ask(&ClientMessage::UploadEnd { id: "x".into() }, true).is_none());
        for i in 0..MAX_IN_FLIGHT {
            assert!(h.ask(&list(&i.to_string()), true).is_none());
        }
        assert_eq!(error(&h.ask(&list("多"), true).unwrap()), "busy");
        for _ in 0..MAX_IN_FLIGHT {
            assert_eq!(error(&h.next().await), "no_session");
        }
        assert!(h.ask(&list("又可以了"), true).is_none());

        let mut none = HistoryAnswerer::new(None, "t");
        assert_eq!(error(&none.ask(&list("1"), true).unwrap()), "unsupported");
    }

    #[test]
    fn an_answer_is_withheld_once_control_is_gone() {
        let ok = ServerMessage::HistoryReply { id: "1".into(), data: Some(serde_json::json!({"x":1})), error: None };
        assert_eq!(guard(ok.clone(), true), ok);
        assert_eq!(error(&guard(ok, false)), "not_allowed");
    }
}
