//! 插件协议使用 Content-Length 帧，和到 agent 的按行连接独立。
use std::io::{self, BufRead, Write};
use winc_config::Json;

pub(super) fn read(input: &mut impl BufRead) -> Option<Json> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim().is_empty() {
            break;
        }
        let (key, v) = line.split_once(':')?;
        if key.eq_ignore_ascii_case("Content-Length") {
            length = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; length.filter(|n| *n <= 32 << 20)?];
    input.read_exact(&mut body).ok()?;
    Json::parse(std::str::from_utf8(&body).ok()?)
}
pub(super) fn write(out: &mut impl Write, msg: &Json) -> io::Result<()> {
    let body = msg.compact();
    write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    out.flush()
}

/// 诊断只记录事件类型、时间与大小，既不记会话号也不输出会话正文。
pub(super) struct Trace {
    kind: &'static str,
    start: std::time::Instant,
    offset: usize,
}
pub(super) fn trace_start(signal: &super::Signal, offset: usize) -> Option<Trace> {
    use super::Signal;
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("WINC_AGENT_TRACE").is_some()) {
        return None;
    }
    let kind = match signal {
        Signal::Task(_) => "task",
        Signal::Reply(..) => "reply",
        Signal::Tool(..) => "tool",
        Signal::Usage(_) => "usage",
        Signal::Steered(..) => "steer",
        Signal::ConfigFailed(_) => "config",
        Signal::Attention(..) => "attention",
        Signal::List => "list",
    };
    Some(Trace {
        kind,
        start: std::time::Instant::now(),
        offset,
    })
}
impl Trace {
    pub(super) fn finish(&self, out: &[Json]) {
        let micros = self.start.elapsed().as_micros();
        let bytes: usize = out[self.offset..].iter().map(|m| m.compact().len()).sum();
        eprintln!("agent {} {micros}us {bytes}B", self.kind);
    }
}
