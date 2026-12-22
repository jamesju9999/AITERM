//! 觀看端送檔。一次一塊、收到 ack 才送下一塊，不碰網路。
//!
//! 停等而不是一次排進佇列：連線上最多只有一塊檔案排在按鍵前面，傳大檔時
//! 打字與 Ctrl+C 才不會卡住。

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::protocol::{ClientMessage, ServerMessage};
use super::upload::{CHUNK_BYTES, UPLOAD_TIMEOUT};

/// 上層交下來的一個檔案。`done` 收到遠端路徑，或失敗原因的代碼。
#[derive(Debug)]
pub struct UploadRequest {
    pub name: String,
    pub data: Vec<u8>,
    pub done: oneshot::Sender<Result<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadProgress {
    pub name: String,
    pub sent: u64,
    pub total: u64,
}

struct Active {
    id: String,
    req: UploadRequest,
    /// 已經送出的位元組。
    offset: usize,
    /// 主控端確認收到的位元組。
    acked: u64,
    next_seq: u32,
    deadline: Instant,
}

#[derive(Default)]
pub struct UploadSender {
    active: Option<Active>,
}

impl UploadSender {
    pub fn is_idle(&self) -> bool {
        self.active.is_none()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.active.as_ref().map(|a| a.deadline)
    }

    pub fn progress(&self) -> Option<UploadProgress> {
        self.active.as_ref().map(|a| UploadProgress {
            name: a.req.name.clone(),
            sent: a.acked,
            total: a.req.data.len() as u64,
        })
    }

    /// 開始一個檔案，回傳要送出的第一則訊息。呼叫前要先確認 `is_idle()`。
    pub fn start(&mut self, req: UploadRequest) -> ClientMessage {
        let id = uuid::Uuid::new_v4().to_string();
        let msg = ClientMessage::UploadBegin {
            id: id.clone(),
            name: req.name.clone(),
            size: req.data.len() as u64,
        };
        self.active = Some(Active {
            id,
            req,
            offset: 0,
            acked: 0,
            next_seq: 0,
            deadline: Instant::now() + UPLOAD_TIMEOUT,
        });
        msg
    }

    /// 處理主控端的回覆，回傳下一則要送的訊息。不是這個檔案的回覆會忽略。
    pub fn on_reply(&mut self, reply: &ServerMessage) -> Option<ClientMessage> {
        let id = match reply {
            ServerMessage::UploadAck { id, .. }
            | ServerMessage::UploadDone { id, .. }
            | ServerMessage::UploadFailed { id, .. } => id,
            _ => return None,
        };
        if self.active.as_ref().is_none_or(|a| a.id != *id) {
            return None;
        }
        match reply {
            ServerMessage::UploadAck { received, .. } => self.next(*received),
            ServerMessage::UploadDone { path, .. } => {
                self.finish(Ok(path.clone()));
                None
            }
            ServerMessage::UploadFailed { reason, .. } => {
                self.finish(Err(reason.clone()));
                None
            }
            _ => None,
        }
    }

    /// 等太久了：通知呼叫端，並回傳要送給主控端的中止訊息。
    pub fn time_out(&mut self) -> Option<ClientMessage> {
        self.abort("timeout")
    }

    fn next(&mut self, received: u64) -> Option<ClientMessage> {
        let a = self.active.as_mut()?;
        if received != a.offset as u64 {
            return self.abort("bad_data");
        }
        a.acked = received;
        a.deadline = Instant::now() + UPLOAD_TIMEOUT;
        if a.offset == a.req.data.len() {
            return Some(ClientMessage::UploadEnd { id: a.id.clone() });
        }
        let end = (a.offset + CHUNK_BYTES).min(a.req.data.len());
        let msg = ClientMessage::UploadChunk {
            id: a.id.clone(),
            seq: a.next_seq,
            data: BASE64.encode(&a.req.data[a.offset..end]),
        };
        a.offset = end;
        a.next_seq += 1;
        Some(msg)
    }

    fn abort(&mut self, reason: &str) -> Option<ClientMessage> {
        let id = self.active.as_ref()?.id.clone();
        self.finish(Err(reason.to_string()));
        Some(ClientMessage::UploadAbort { id })
    }

    fn finish(&mut self, result: Result<String, String>) {
        if let Some(a) = self.active.take() {
            // 呼叫端可能已經不等了，忽略即可。
            let _ = a.req.done.send(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::upload::UploadReceiver;

    fn request(data: Vec<u8>) -> (UploadRequest, oneshot::Receiver<Result<String, String>>) {
        let (done, rx) = oneshot::channel();
        (UploadRequest { name: "a.bin".into(), data, done }, rx)
    }

    /// 直接接到真的收檔端，兩邊對協定的理解不同就會在這裡露餡。
    fn run(data: Vec<u8>) -> Vec<u8> {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = UploadReceiver::with_dir(tmp.path().join("up"));
        let mut sender = UploadSender::default();
        let (req, mut done) = request(data);
        let mut next = Some(sender.start(req));
        while let Some(msg) = next {
            let reply = host.handle(&msg, true).expect("host must reply");
            next = sender.on_reply(&reply);
        }
        assert!(sender.is_idle());
        let path = done.try_recv().expect("finished").expect("succeeded");
        std::fs::read(path).unwrap()
    }

    #[test]
    fn files_of_every_awkward_size_survive_the_round_trip() {
        for len in [0, 1, CHUNK_BYTES - 1, CHUNK_BYTES, CHUNK_BYTES + 1, CHUNK_BYTES * 2] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            assert_eq!(run(data.clone()), data, "length {len}");
        }
    }

    #[test]
    fn progress_follows_what_the_host_confirmed() {
        let mut s = UploadSender::default();
        assert_eq!(s.progress(), None);
        let (req, _done) = request(vec![0; CHUNK_BYTES + 1]);
        let ClientMessage::UploadBegin { id, .. } = s.start(req) else { panic!() };
        s.on_reply(&ServerMessage::UploadAck { id: id.clone(), received: 0 });
        assert_eq!(s.progress().unwrap().sent, 0);
        s.on_reply(&ServerMessage::UploadAck { id, received: CHUNK_BYTES as u64 });
        assert_eq!(s.progress().unwrap().sent, CHUNK_BYTES as u64);
    }

    #[test]
    fn a_host_refusal_reaches_the_caller() {
        let mut s = UploadSender::default();
        let (req, mut done) = request(vec![1]);
        let ClientMessage::UploadBegin { id, .. } = s.start(req) else { panic!() };
        assert_eq!(s.on_reply(&ServerMessage::UploadFailed { id, reason: "too_large".into() }), None);
        assert_eq!(done.try_recv().unwrap(), Err("too_large".to_string()));
        assert!(s.is_idle());
    }

    #[test]
    fn replies_for_another_upload_are_ignored() {
        let mut s = UploadSender::default();
        let (req, mut done) = request(vec![1]);
        s.start(req);
        s.on_reply(&ServerMessage::UploadFailed { id: "stale".into(), reason: "x".into() });
        assert!(!s.is_idle());
        assert!(done.try_recv().is_err());
    }

    #[test]
    fn timing_out_tells_both_sides() {
        let mut s = UploadSender::default();
        let (req, mut done) = request(vec![1]);
        s.start(req);
        assert!(s.deadline().is_some());
        assert!(matches!(s.time_out(), Some(ClientMessage::UploadAbort { .. })));
        assert_eq!(done.try_recv().unwrap(), Err("timeout".to_string()));
        assert_eq!(s.deadline(), None);
    }
}
