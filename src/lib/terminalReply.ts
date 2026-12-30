// 終端機自動送出的回覆（游標位置、型號、底色……），不是人按的鍵。規則與
// aiterm-core 的 share/terminal_reply.rs 相同；`1;2`～`1;8` 的 R 是 Shift／Ctrl＋F3。
const REPLY =
  // eslint-disable-next-line no-control-regex
  /^(?:\x1b\[(?:[?>=][\d;]+c|\??[\d;]+n|\??[\d;]+\$y|[\d;]+t|(?!1;[2-8]R)\??\d+;[\d;]*R)|\x1b[\]P][^\x07\x1b]*(?:\x07|\x1b\\))+$/;

export const isTerminalReply = (data: string) => REPLY.test(data);
