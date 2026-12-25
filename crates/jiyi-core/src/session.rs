//! Streaming .jiyi writer and reader. A valid stream requires a typed header
//! and a trailer binding all records to their count and digest.
//! Hash trimmed original records so CRLF copies retain their original digest.
use super::*;
use serde_json::Value;
use std::io::BufRead;
#[cfg(unix)]
use std::io::{BufWriter, Write};

const MAX_LINE: usize = 2 * MIB;
const MAX_FILE: usize = 4096 * MIB;
const MAX_LINES: usize = MAX_HITS * 2 + 1024;

pub fn validate_header(item: &Value) -> Result<()> {
    if item["schema"] != SESSION_SCHEMA || item["session_format"].as_u64() != Some(SESSION_FORMAT) {
        return Err("会话标识或格式不受支持，请选择辑佚数据恢复生成的 .jiyi v1 会话。".into());
    }
    Ok(())
}

fn check_size(bytes: usize) -> Result<()> {
    if bytes > MAX_FILE {
        return Err("limit:会话超过大小上限，请重新选择或按分区扫描。".into());
    }
    Ok(())
}

#[cfg(unix)]
pub fn save() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut out = BufWriter::new(io::stdout().lock());
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut line = Vec::new();
    for number in 0..=MAX_HITS + 1 {
        line.clear();
        input
            .by_ref()
            .take((MAX_LINE + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if line.len() > MAX_LINE {
            return Err("单条记录过大，无法保存会话。".into());
        }
        if !line.ends_with(b"\n") {
            return Err("会话保存已中断。".into());
        }
        if number > 0 && line == b"\n" {
            let footer =
                json!({"end":true,"count":number-1,"sha256":format!("{:x}", digest.finalize())});
            check_size(bytes + footer.to_string().len() + 1)?;
            writeln!(out, "{footer}")?;
            out.flush()?;
            return Ok(());
        }
        if number == 0 {
            validate_header(&serde_json::from_slice(&line)?)?;
        }
        bytes += line.len();
        check_size(bytes)?;
        digest.update(&line);
        out.write_all(&line)?;
    }
    Err("limit:候选条数达到上限，请按分区扫描。".into())
}

#[cfg(unix)]
pub fn load(args: &[String]) -> Result<()> {
    let mut out = BufWriter::new(io::stdout().lock());
    let max_lines = args
        .get(2)
        .map_or(Ok(MAX_LINES), |s| s.parse())?
        .min(MAX_LINES);
    let result = read(io::stdin().lock(), max_lines, |number, record, _| {
        if !record.is_empty() {
            write!(out, "{number}\t")?;
            out.write_all(record)?;
        }
        out.write_all(b"\n")?;
        if record.is_empty() || number == 1 {
            out.flush()?;
        }
        Ok(())
    });
    // Explicitly flush complete rows even on a recoverable short read.
    out.flush()?;
    result
}

pub fn read(
    mut input: impl BufRead,
    max_lines: usize,
    mut receive: impl FnMut(usize, &[u8], Value) -> Result<()>,
) -> Result<()> {
    let mut digest = Sha256::new();
    let mut have_header = false;
    let mut count = 0;
    let mut finished = false;
    let mut line = Vec::new();
    let mut total = 0;
    let mut notified = 0;
    let max_lines = max_lines.min(MAX_LINES);
    for number in 1.. {
        line.clear();
        let n = input
            .by_ref()
            .take((MAX_LINE + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        total += n;
        check_size(total)?;
        if number > max_lines {
            return Err("limit:会话行数超过上限。".into());
        }
        if n > MAX_LINE {
            return Err(format!("第 {number} 行过长，请选择 .jiyi 会话文件。").into());
        }
        let terminated = line.ends_with(b"\n");
        let mut record = line.trim_ascii();
        if !have_header {
            if let Some(rest) = record.strip_prefix(b"\xef\xbb\xbf") {
                record = rest.trim_ascii();
            }
        }
        if record.is_empty() {
            // Keep cancellation responsive even on long runs of blank lines.
            if total - notified >= MIB {
                receive(number, b"", Value::Null)?;
                notified = total;
            }
            continue;
        }
        if finished {
            return Err(format!("第 {number} 行存在多余数据，请使用原会话文件。").into());
        }
        let item = match serde_json::from_slice::<Value>(record) {
            Ok(v) if v.is_object() => v,
            _ if !have_header => {
                let message = format!(
                    "第 {number} 行无法识别。请选择 .jiyi 会话文件，原始镜像请在首页单独打开。"
                );
                return Err(message.into());
            }
            Err(e) if e.is_eof() && count > 0 && !terminated && record.starts_with(b"{") => {
                return Err(format!(
                    "partial:会话的末行（第 {number} 行）被截断，之前有 {count} 条完整记录。"
                )
                .into())
            }
            _ => {
                return Err(format!("会话第 {number} 行损坏或编码异常，请重新复制原文件。").into())
            }
        };
        if !have_header {
            validate_header(&item)?;
            have_header = true;
        } else if let Some(end) = item.get("end") {
            if end != true {
                return Err(format!("会话第 {number} 行结束标记无效。").into());
            }
            if item["count"].as_u64() != Some(count)
                || item["sha256"] != format!("{:x}", digest.clone().finalize())
            {
                return Err("会话记录数或校验值不符，文件可能被改动。请重新复制原文件。".into());
            }
            finished = true;
            continue;
        } else {
            count += 1;
            if count > MAX_HITS as u64 {
                return Err("limit:候选条数达到上限，请按分区扫描。".into());
            }
            // v1 writers assign IDs in stream order. Legacy rows may omit
            // them, in which case the reader supplies that same ordinal.
            if item.get("id").is_some_and(|id| id.as_u64() != Some(count)) {
                return Err(
                    format!("第 {number} 行候选编号重复或顺序无效，应为 #{count}。").into(),
                );
            }
            if item["ranges"].as_array().is_none_or(Vec::is_empty) || !item["why"].is_string() {
                return Err(format!("第 {number} 行的候选文件信息无效。").into());
            }
        }
        digest.update(record);
        digest.update(b"\n");
        receive(number, record, item)?;
    }
    if !have_header {
        return Err("会话文件为空，没有可读取的记录。请选择其他副本，或从原来源重新扫描。".into());
    }
    if !finished {
        if count > 0 {
            return Err(format!("partial:会话缺少结束标记，已读取 {count} 条完整记录。").into());
        }
        return Err("会话文件不完整，可能在保存或复制时中断。请重新复制原文件或重新扫描。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_mismatched_header_is_rejected_before_emitting_rows() {
        for header in [
            json!({}),
            json!({"session_format":1}),
            json!({"session_format":2}),
            json!({"schema":SESSION_SCHEMA}),
            json!({"schema":RESCUE_SCHEMA,"session_format":1}),
            json!({"schema":SESSION_SCHEMA,"session_format":2}),
            json!({"schema":SESSION_SCHEMA,"session_format":"1"}),
        ] {
            let data = format!("{header}\n");
            let err = read(data.as_bytes(), 3, |_, _, _| panic!("unexpected row")).unwrap_err();
            assert!(!err.to_string().starts_with("partial:"));
        }
    }

    #[test]
    fn only_truncation_allows_explicit_salvage() {
        let header = json!({"schema":SESSION_SCHEMA,"session_format":SESSION_FORMAT});
        let row = json!({"ranges":[[1,2]],"why":"ok"});
        let data = format!("{header}\n{row}\n");
        let hash = format!("{:x}", Sha256::digest(&data));
        let check = |tail: &str| {
            let src = format!("{data}{tail}");
            let err = read(src.as_bytes(), 3, |_, _, _| Ok(())).unwrap_err();
            err.to_string().starts_with("partial:")
        };
        assert!(check(""));
        assert!(check("{\"end\":true,"));
        assert!(!check("{!"));
        assert!(!check("{\n"));
        for footer in [
            json!({"end": true}),
            json!({"end": true,"count":1}),
            json!({"end": true,"sha256":hash}),
            json!({"end": true,"count":2,"sha256":hash}),
            json!({"end": true,"count":1,"sha256":"invalid"}),
        ] {
            assert!(!check(&footer.to_string()));
        }
    }
}
