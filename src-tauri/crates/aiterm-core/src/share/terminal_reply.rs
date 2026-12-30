//! 分辨「終端機自動送出的回覆」與「人按的鍵」。
//!
//! vi、Claude Code 這類程式會問終端機問題（游標在哪、什麼型號、底色是什麼），
//! 終端機把答案當成輸入送回去。分享時兩端各有一個終端機，會各答一次；程式只
//! 預期一份，多的那份會被當成按鍵——vi 會因此亂跳、指令失效。

/// 整段都是終端機的自動回覆，沒有任何人按的鍵。
pub fn is_terminal_reply(mut data: &[u8]) -> bool {
    if data.is_empty() {
        return false;
    }
    while !data.is_empty() {
        match one(data) {
            Some(n) => data = &data[n..],
            None => return false,
        }
    }
    true
}

/// 開頭那一則回覆的長度；不是回覆就是 `None`。
fn one(data: &[u8]) -> Option<usize> {
    let rest = data.strip_prefix(b"\x1b")?;
    match *rest.first()? {
        b'[' => {
            let body = &rest[1..];
            let end = body.iter().position(|b| (0x40..=0x7e).contains(b))?;
            is_csi_reply(&body[..end], body[end]).then_some(end + 3)
        }
        // OSC（顏色）與 DCS（設定值、版本）：鍵盤不會產生，到結束符號為止。
        b']' | b'P' => {
            let body = &rest[1..];
            let st = body.windows(2).position(|w| w == b"\x1b\\").map(|i| i + 2);
            let bel = body.iter().position(|b| *b == 7).map(|i| i + 1);
            let end = match (st, bel) {
                (Some(a), Some(b)) => a.min(b),
                (a, b) => a.or(b)?,
            };
            Some(end + 2)
        }
        _ => None,
    }
}

fn is_csi_reply(params: &[u8], end: u8) -> bool {
    let numbers = |p: &[u8]| !p.is_empty() && p.iter().all(|b| b.is_ascii_digit() || *b == b';');
    let private = params.strip_prefix(b"?");
    match end {
        // 終端機型號。
        b'c' => params.first().is_some_and(|b| b"?>=".contains(b)) && numbers(&params[1..]),
        // 狀態、深淺色。
        b'n' => numbers(private.unwrap_or(params)),
        // 模式是開還是關。
        b'y' => params.strip_suffix(b"$").is_some_and(|p| numbers(p.strip_prefix(b"?").unwrap_or(p))),
        // 視窗大小。
        b't' => numbers(params),
        // 游標位置。`1;2`～`1;8` 跟 Shift／Ctrl＋F3 長得一模一樣，寧可多送一份
        // 回覆，也不要吃掉人按的鍵。
        b'R' => {
            numbers(private.unwrap_or(params))
                && params.contains(&b';')
                && !matches!(params, [b'1', b';', b'2'..=b'8'])
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_recognised_alone_or_back_to_back() {
        for r in [
            "\x1b[?1;2c", "\x1b[>0;276;0c", "\x1b[0n", "\x1b[?997;1n", "\x1b[12;40R", "\x1b[?3;1R", "\x1b[?12;2$y",
            "\x1b[4;2$y", "\x1b[8;24;80t", "\x1b]11;rgb:1010/1010/1010\x1b\\", "\x1b]10;rgb:0/0/0\x07",
            "\x1bP1$r0m\x1b\\", "\x1bP>|xterm.js(5.5.0)\x1b\\",
            "\x1b[2;2R\x1b[>0;276;0c\x1b]11;rgb:1/1/1\x1b\\\x1b[?12;2$y",
        ] {
            assert!(is_terminal_reply(r.as_bytes()), "{r:?}");
        }
    }

    #[test]
    fn nothing_a_person_can_type_or_paste_is_mistaken_for_a_reply() {
        for k in [
            "", "a", "中文", "\r", "\x1b", "\x03", "\x1b[A", "\x1bOR", "\x1b[1;5C", "\x1b[1;2R", "\x1b[1;6R", "\x1b[3~",
            "\x1b[15;2~", "\x1b[Z", "\x1b[200~\x1b[?1;2c\x1b[201~", "\x1b[<0;10;5M", "\x1b[<0;10;5m", "\x1b[M !!",
            "\x1bb", "\x1b[", "\x1b]", "\x1bP", "\x1b[?1;2cx", "x\x1b[?1;2c", "\x1b[13;2u",
        ] {
            assert!(!is_terminal_reply(k.as_bytes()), "{k:?}");
        }
    }
}
