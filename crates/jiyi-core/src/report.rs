//! Render both reports from a bounded stream. File destinations are already
//! exclusively opened by the caller. No paths in an item are opened here.
use super::*;
use serde_json::Value;
use std::io::{BufRead, BufWriter, Write};

use super::html::escaped;
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn human(bytes: &Value) -> String {
    let bytes = bytes.as_u64().unwrap_or(0);
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB"] {
        size /= 1024.0;
        if size < 1024.0 || unit == "TiB" {
            return format!("{size:.1} {unit}");
        }
    }
    unreachable!()
}
fn header(out: &mut impl Write, info: &Value) -> Result<()> {
    let meta = &info["meta"];
    let stats = &info["stats"];
    html::start_document(out, "文件恢复报告")?;
    write!(
        out,
        "<p>{} · {} · {} · 协议 {}</p><p>来源　{}</p></header>",
        escaped(text(&meta["version"])),
        escaped(text(&meta["date"])),
        escaped(text(&info["mode"])),
        escaped(text(&meta["agreement"])),
        escaped(text(&meta["source"]))
    )?;
    write!(
        out,
        "<section>找到 {} 项　　已选 {} 项　　所选大小 {}</section>",
        stats[0].as_u64().unwrap_or(0),
        stats[1].as_u64().unwrap_or(0),
        human(&stats[2])
    )?;
    if meta.get("active_writable").is_some() {
        let yes = |key: &str| if meta[key] == true { "是" } else { "否" };
        write!(
            out,
            "<p>打开时可写挂载　{}　当前可写挂载　{}　曾可写挂载　{}　检测到抽样变化　{}</p>",
            yes("opened_writable"),
            yes("active_writable"),
            yes("was_writable"),
            yes("live_changes")
        )?;
        if meta["was_writable"] == true || meta["live_changes"] == true {
            write!(out,"<strong>读取时若有并发写入，各部分可能来自不同时间。建议先停止写入，制作镜像后重新核对。</strong>")?;
        }
    }
    if let Some(points) = meta["checkpoints"].as_object() {
        for (key, point) in points {
            let mode = escaped(text(&info["modes"][key]));
            if let Some(scope) = point["scope"].as_object() {
                let kinds = scope
                    .get("types")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().map(text).collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                write!(out,"<p>{mode} · 定向扫描 {} 至 {} 字节（不含终点），对齐 {} 字节（0 表示不限），类型 {}</p>",point["scope"]["start"].as_u64().unwrap_or(0),point["scope"]["end"].as_u64().unwrap_or(meta["bytes"].as_u64().unwrap_or(0)),point["scope"]["align"].as_u64().unwrap_or(0),if kinds.is_empty(){"全部".into()}else{escaped(&kinds)})?;
            }
            if let Some(start) = point["batch_start"].as_u64() {
                write!(
                    out,
                    "<p>{mode}，本批起点为 {start} 字节，前一批结果见原会话。</p>"
                )?;
            }
            if let Some(offset) = point["fragment_position"].as_u64() {
                write!(out, "<p>碎片与视频查找已暂停，可从 {offset} 字节继续。</p>")?;
            }
            if let Some(note) = info["notes"][key].as_str() {
                write!(
                    out,
                    "<p>{mode}。{}</p><details><summary>密集特征探测受限区域与补扫状态</summary>",
                    escaped(note)
                )?;
                let reviewed = point["reviewed"].as_u64().unwrap_or(0) as usize;
                for (i, region) in point["regions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let state = match (i.cmp(&reviewed), point["review_cursor"].as_u64()) {
                        (std::cmp::Ordering::Less, _) => "已补扫".to_owned(),
                        (std::cmp::Ordering::Equal, Some(pos)) => {
                            format!("已部分补扫，下次从 {pos} 字节继续")
                        }
                        _ => "待补扫".to_owned(),
                    };
                    let start = region[0].as_u64().ok_or("报告区域无效")?;
                    let end = region[1].as_u64().ok_or("报告区域无效")?.saturating_sub(1);
                    write!(out, "<p>{state}　偏移 {start} 到 {end} 字节</p>")?;
                }
                write!(out, "</details>")?;
            }
        }
    }
    if let Some(warning) = meta["partial_warning"].as_str().filter(|v| !v.is_empty()) {
        write!(out, "<strong>{}</strong>", escaped(warning))?;
    }
    if meta["complete"] != true {
        write!(
            out,
            "<strong>扫描未完成 · {}</strong>",
            escaped(text(&info["limit"]))
        )?;
    }
    if meta["directory_tree"] == true {
        write!(
            out,
            "<p><a href='directory.html'>展开查看全部候选目录</a></p>"
        )?;
    }
    let headings = if meta["report_only"] == true {
        write!(
            out,
            "<p>仅导出扫描报告。下表最多显示前 1000 项，完整候选见 manifest.json。</p>"
        )?;
        ["候选名称", "大小", "勾选状态", "等级及依据"]
    } else {
        ["恢复文件", "等级及依据", "状态", "SHA-256 / SM3"]
    };
    write!(
        out,
        r#"<div class="records"><table><thead><tr><th scope="col">{}</th></tr></thead><tbody>"#,
        headings.join(r#"</th><th scope="col">"#)
    )?;
    Ok(())
}
fn row(page: &mut impl Write, item: &Value, checks: &Value, only: bool) -> Result<()> {
    let mut evidence = format!(
        "#{} · {} · {}",
        item["id"].as_u64().unwrap_or_default(),
        text(&item["grade"]),
        text(&item["why"])
    );
    if let Some(spans) = item["uncertain"].as_array().filter(|s| !s.is_empty()) {
        evidence.push_str(" · 待核对区间（文件内偏移 + 长度，字节）");
        for span in spans.iter().take(8) {
            if let (Some(at), Some(len)) = (span[0].as_u64(), span[1].as_u64()) {
                evidence.push_str(&format!(" {at}+{len}"));
            }
        }
        if spans.len() > 8 {
            evidence.push_str(" … 详见清单 uncertain 字段");
        }
    }
    if let Some(key) = item["assessment"].as_str().filter(|k| !k.is_empty()) {
        evidence.push_str(&format!(
            " · 恢复前检查 {} · {}",
            text(&checks[key]),
            text(&item["assessment_detail"])
        ));
    }
    if only {
        let mark = if item["selected"] == 1 || item["selected"] == true {
            "已选"
        } else {
            "未选"
        };
        write!(
            page,
            "<tr><td>{}</td><td>{}</td><td>{mark}</td><td>{}</td></tr>",
            escaped(text(&item["name"])),
            human(&item["size"]),
            escaped(&evidence)
        )?;
    } else {
        let mut state = item["error"]
            .as_str()
            .or(item["warning"].as_str())
            .unwrap_or("已写入")
            .to_owned();
        if let Some(detail) = item["structure_detail"].as_str().filter(|v| !v.is_empty()) {
            state.push_str(" · ");
            state.push_str(detail);
        }
        if let Some(first) = item["duplicate_of"].as_u64() {
            state.push_str(&format!(" · 与第 {first} 项内容相同"));
        }
        let path = item["path"].as_str().unwrap_or_else(|| text(&item["name"]));
        write!(
            page,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"hash\">{}<br>{}</td></tr>",
            escaped(path),
            escaped(&evidence),
            escaped(&state),
            escaped(text(&item["sha256"])),
            escaped(text(&item["sm3"]))
        )?;
    }
    Ok(())
}

fn finish(page: &mut impl Write, summary: &Value, only: bool) -> Result<()> {
    write!(page, "</tbody></table></div>")?;
    if summary["cancelled"] == true {
        write!(
            page,
            "<strong>恢复已停止，仅列出已处理的项目。请重新核对剩余勾选。</strong>"
        )?;
    }
    if !only {
        let n = |key: &str| summary[key].as_u64().unwrap_or(0);
        write!(
            page,
            "<section>已写入 {} 项　　失败 {} 项　　提示 {} 项　　修复材料 {} 项</section>",
            n("written"),
            n("failed"),
            n("warnings"),
            n("streams")
        )?;
        write!(page,"<p>结构需复核 {} 项　检查受限 {} 项　内容重复 {} 项。重复副本均已保留。结构检查只覆盖部分格式，建议在对应应用中打开副本核对。</p>",n("review"),n("limited"),n("duplicates"))?;
        write!(
            page,
            "<p>完整明细见 manifest.json。请在工作台点击“校验恢复结果”核对副本。</p>"
        )?;
    }
    write!(page, "</main></body></html>")?;
    Ok(())
}

fn record(input: &mut impl BufRead, buf: &mut Vec<u8>) -> Result<bool> {
    buf.clear();
    input.take((2 * MIB + 1) as u64).read_until(b'\n', buf)?;
    if buf.pop() != Some(b'\n') {
        return Err("报告记录过大或写入中断。".into());
    }
    Ok(!buf.is_empty())
}

pub fn run(args: &[String]) -> Result<()> {
    let fd = args.get(2).ok_or("缺少报告句柄")?.parse::<i32>()?;
    if fd < 3 || unsafe { libc::fcntl(fd, libc::F_GETFL) } < 0 {
        return Err("报告句柄无效".into());
    }
    let mut input = io::stdin().lock();
    let mut manifest = BufWriter::new(io::stdout().lock());
    // The inherited descriptor is exclusively for the new report.html file.
    let mut page = BufWriter::new(unsafe { File::from_raw_fd(fd) });
    let mut buf = Vec::new();
    record(&mut input, &mut buf)?;
    let info: Value = serde_json::from_slice(&buf)?;
    header(&mut page, &info)?;
    let only = info["meta"]["report_only"] == true;
    let mut meta = serde_json::to_vec(&info["meta"])?;
    if meta.pop() != Some(b'}') {
        return Err("报告信息无效".into());
    }
    manifest.write_all(&meta)?;
    manifest.write_all(b",\"results\":[")?;
    let mut count = 0;
    let summary = loop {
        if !record(&mut input, &mut buf)? {
            return Err("缺少报告汇总".into());
        }
        let item: Value = serde_json::from_slice(&buf)?;
        if item.get("cancelled").is_some() {
            break item;
        }
        if count > 0 {
            manifest.write_all(b",")?;
        }
        manifest.write_all(&buf)?;
        row(&mut page, &item, &info["checks"], only)?;
        count += 1;
    };
    write!(
        manifest,
        "],\"export_cancelled\":{},\"candidates\":[",
        summary["cancelled"] == true
    )?;
    let mut groups = std::collections::BTreeMap::<u64, Vec<u64>>::new();
    let mut members = 0;
    count = 0;
    while record(&mut input, &mut buf)? {
        if count > 0 {
            manifest.write_all(b",")?;
        }
        manifest.write_all(&buf)?;
        if only && count < 1000
            || members < 1000 && info["meta"]["conflict_count"].as_u64().unwrap_or(0) > 0
        {
            let item: Value = serde_json::from_slice(&buf)?;
            if only && count < 1000 {
                row(&mut page, &item, &info["checks"], true)?;
            }
            if let (Some(group), Some(id)) = (item["conflict_group"].as_u64(), item["id"].as_u64())
            {
                groups.entry(group).or_default().push(id);
                members += 1;
            }
        }
        count += 1;
    }
    if !groups.is_empty() {
        write!(page, "</tbody></table></div><h2>数据区重叠</h2><p>同组候选直接或间接共用数据块，可能发生覆盖。摘要只能核对导出副本。最多显示 1000 项，完整分组见 manifest.json 的 conflict_group。</p><div><table><tbody>")?;
        for (group, ids) in groups {
            write!(page, "<tr><th>冲突组 {group}</th><td>")?;
            for id in ids {
                write!(page, "#{id} ")?;
            }
            write!(page, "</td></tr>")?;
        }
    }
    finish(&mut page, &summary, only)?;
    page.flush()?;
    write!(manifest, "],\"warnings\":{}}}", summary["warnings"])?;
    manifest.flush()?;
    Ok(())
}
