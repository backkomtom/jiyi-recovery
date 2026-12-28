//! Rebuilding writes a derived movie. Never use this path for ordinary exports.
use super::*;
use engine::Input;

pub fn rebuild_video(
    session: &mut Session,
    target: &Target,
    index: usize,
    rate: Option<(u32, u32)>,
    reference: Option<(u64, u64)>,
) -> Result<Value> {
    let plan = session
        .points
        .get("deep")
        .and_then(|p| p.rebuilds.get(index))
        .copied()
        .ok_or("没有对应的重建记录，请先查找碎片与视频")?;
    let src = &mut session.src;
    target.check(src)?;
    src.verify()?;
    if !plan.valid(src.size)
        || reference.is_some_and(|(p, n)| n == 0 || n > 16 * MIB || n > src.size.saturating_sub(p))
    {
        return Err("重建范围或参考索引无效".into());
    }
    if plan.width == 0 && reference.is_none() {
        return Err(
            "需要同一来源中编码设置一致的完好 moov 索引，请指定 --reference 起点:长度".into(),
        );
    }
    let mut ranges = plan.ranges.to_vec();
    ranges.extend(reference);
    if let Some(map) = &src.partial {
        for &(at, len) in &ranges {
            if map.gaps.iter().any(|&(p, n)| p < at + len && at < p + n) {
                return Err("重建数据与缺失区间重叠".into());
            }
        }
    }
    let before = src
        .raw
        .then(|| transfer(&src.file, src.size, &ranges, None))
        .transpose()?;
    let request = json!({"ranges":plan.ranges, "reference":&ranges[1..], "rate":rate});
    let (start, len) = plan.ranges[0];
    // Each additional AAC packet adds a 32-bit size and a 64-bit chunk offset.
    let audio_index = (len / 4).min(1_000_000) * 12;
    space(
        &target.dir,
        len.saturating_add(plan.frames * 32 + audio_index + MIB),
    )?;
    let root = private_dir(&target.dir, "辑佚_重建")?;
    let path = format!("files/重建_{start:016X}.mp4");
    let result = create(&root, &path, |out| {
        let mut cmd = command("rebuild-video")?;
        cmd.arg(src.size.to_string());
        src.file.attach(&mut cmd, false)?;
        pass(&mut cmd, out);
        let mut process = Process::spawn(cmd.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
        send(&mut process.input(), &request)?;
        let mut bytes = Vec::new();
        process.monitor(|p| Ok(p.output().take(65537).read_to_end(&mut bytes)?))?;
        if bytes.len() > 65536 {
            return Err("重建响应过长".into());
        }
        process.finish()?;
        let mut info: Value = serde_json::from_slice(&bytes)?;
        out.sync_all()?;
        src.check()?;
        if let Some(before) = before {
            if before != transfer(&src.file, src.size, &ranges, None)? {
                return Err("重建过程中来源内容变化".into());
            }
        }
        let check = json_file("hash", out)?;
        if info["derived"] != true
            || !valid_hash(field(&info, "sha256"))
            || info["sha256"] != check["sha256"]
        {
            return Err("视频重建回读校验失败".into());
        }
        info["sm3"] = check["sm3"].clone();
        info["source_ranges"] = json!(ranges);
        let warning = match field(&info, "audio_status") {
            "recovered" => "已保留 AAC 音轨，时间信息为推算值，请播放核对口型、帧序和时长。",
            "no_gaps" => "没有找到交错存放的音频，已生成无声视频。请核对帧序和时长。",
            "unknown_fps" => "缺少原始帧率，已生成无声视频。可用命令行 --fps 指定原帧率后重试。",
            _ => "无法确认 AAC 帧边界、声道或时长，已生成无声视频。请核对帧序和时长。",
        };
        info["warning"] = json!(warning);
        running()?;
        Ok(info)
    });
    let mut info = match result {
        Ok(info) => info,
        Err(error) => {
            let _ = fs::remove_dir(root.join("files"));
            let _ = fs::remove_dir(&root);
            return Err(error);
        }
    };
    let manifest = json!({"schema":MANIFEST_SCHEMA, "manifest_format":MANIFEST_FORMAT,
        "derived":true, "results":[&info], "warnings":1});
    atomic_new(&root.join("manifest.json"), |out| send(out, &manifest)).map_err(|cause| {
        OutputError {
            path: root.clone(),
            message: "已保存重建视频，清单生成失败",
            cause,
        }
    })?;
    info["directory"] = json!(root);
    Ok(info)
}
