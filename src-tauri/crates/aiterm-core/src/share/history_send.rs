//! 觀看端：把提問紀錄的請求對上回答。

use std::collections::HashMap;

use serde_json::Value;
use tokio::sync::oneshot;

use super::protocol::ClientMessage;

#[derive(Debug, Clone)]
pub enum HistoryQuery {
    List { known: Option<String> },
    Turn { log: String, question: String },
}

#[derive(Debug)]
pub struct HistoryRequest {
    pub query: HistoryQuery,
    pub done: oneshot::Sender<Result<Value, String>>,
}

#[derive(Default)]
pub struct HistoryPending(HashMap<String, oneshot::Sender<Result<Value, String>>>);

impl HistoryPending {
    pub fn start(&mut self, req: HistoryRequest) -> ClientMessage {
        // 上層等不下去時會丟掉接收端，順便清掉。
        self.0.retain(|_, tx| !tx.is_closed());
        let id = uuid::Uuid::new_v4().to_string();
        self.0.insert(id.clone(), req.done);
        match req.query {
            HistoryQuery::List { known } => ClientMessage::HistoryList { id, known },
            HistoryQuery::Turn { log, question } => ClientMessage::HistoryTurn { id, log, question },
        }
    }

    pub fn on_reply(&mut self, id: &str, data: Option<Value>, error: Option<String>) {
        if let Some(tx) = self.0.remove(id) {
            let _ = tx.send(data.ok_or_else(|| error.unwrap_or_else(|| "io_error".to_string())));
        }
    }
}
