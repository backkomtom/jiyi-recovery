//! Local-only device observations and version matching. Return only the
//! measurements needed for display, never SMART identifiers or log text.
use super::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

fn smart(input: &Value) -> Value {
    let mut measurements = Vec::new();
    let mut risk = false;
    let passed = input
        .pointer("/smart_status/passed")
        .and_then(Value::as_bool);
    if let Some(attributes) = input
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for attr in attributes {
            let title = match attr["id"].as_u64() {
                Some(5) => "重映射扇区",
                Some(197) => "待处理扇区",
                Some(198) => "离线不可校正扇区",
                _ => continue,
            };
            if let Some(n) = attr.pointer("/raw/value").and_then(Value::as_u64) {
                risk |= n > 0;
                measurements.push((title, n));
            }
        }
    }
    let nvme = &input["nvme_smart_health_information_log"];
    for (key, title, threshold) in [
        ("media_errors", "介质错误", 1),
        ("critical_warning", "关键警告", 1),
        ("percentage_used", "寿命使用量 (%)", 100),
    ] {
        if let Some(n) = nvme[key].as_u64() {
            risk |= n >= threshold;
            measurements.push((title, n));
        }
    }
    if let Some(n) = input
        .pointer("/temperature/current")
        .and_then(Value::as_u64)
    {
        measurements.push(("温度 (°C)", n));
    }
    let code = input
        .pointer("/smartctl/exit_status")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let state = if passed == Some(false) || code & 8 != 0 {
        "设备报告故障"
    } else if risk || code & 0xf0 != 0 {
        "存在风险记录"
    } else if passed == Some(true) && code == 0 {
        "SMART 综合状态通过"
    } else {
        "健康状态未知"
    };
    json!({"state":state,"metrics":measurements})
}

#[derive(Deserialize)]
struct Map {
    schema: String,
    format: u8,
    size: u64,
    offset: u64,
    gaps: Vec<(u64, u64)>,
}

fn project(map: Map) -> Result<Value> {
    if map.schema != RESCUE_SCHEMA
        || map.format != RESCUE_FORMAT
        || map.size == 0
        || map.offset > map.size
        || map.gaps.len() > 32_000
    {
        return Err("无效的容错记录".into());
    }
    let count = map.size.min(256);
    let mut cells = Vec::new();
    let mut previous = 0;
    let mut missing = 0;
    for &(start, len) in &map.gaps {
        if start < previous || len == 0 || len > map.offset.saturating_sub(start) {
            return Err("缺失区间无效".into());
        }
        previous = start + len;
        missing += len;
    }
    let boundary = |i| ((map.size as u128 * i as u128) / count as u128) as u64;
    let mut next = 0;
    for index in 0..count {
        let (start, end) = (boundary(index), boundary(index + 1));
        while next < map.gaps.len() && map.gaps[next].0 + map.gaps[next].1 <= start {
            next += 1;
        }
        let state = if next < map.gaps.len() && map.gaps[next].0 < end {
            "gap"
        } else if start >= map.offset {
            "pending"
        } else if end > map.offset {
            "partial"
        } else {
            "read"
        };
        cells.push((start, end, state));
    }
    Ok(
        json!({"cells":cells,"missing":missing,"read":map.offset-missing,"pending":map.size-map.offset}),
    )
}

#[derive(Deserialize)]
struct Version {
    names: Vec<(String, String)>,
    inode: Option<(u64, u64)>,
    size: u64,
}

// A name is only a lead. An exact content match is assigned by the caller
// after recomputing the full SHA-256 of both open descriptors.
fn related(reference: Version, choices: Vec<Version>) -> Result<Vec<&'static str>> {
    // The UI sends at most 512 rows with one current name and 16 aliases each.
    // Allow for Unicode expansion when lowercasing the 64 KiB source labels.
    if choices.len() > 512
        || std::iter::once(&reference).chain(&choices).any(|v| {
            v.names.len() > 17
                || v.names
                    .iter()
                    .map(|(s, ext)| s.len() + ext.len())
                    .sum::<usize>()
                    > 3 * 64 * 1024
        })
    {
        return Err("相关版本的名称或记录数超过上限".into());
    }
    let mut families = HashSet::new();
    let mut names = HashSet::new();
    for (name, ext) in &reference.names {
        let family = assessment::family(ext);
        families.insert(family);
        if !name.is_empty() {
            names.insert((family, name));
        }
    }
    Ok(choices
        .iter()
        .map(|candidate| {
            if reference.inode.is_some() && reference.inode == candidate.inode {
                return "同一 inode 线索";
            }
            let mut comparable = false;
            for (name, ext) in &candidate.names {
                let family = assessment::family(ext);
                if names.contains(&(family, name)) {
                    return "同名同类，待核对";
                }
                comparable |= families.contains(family);
            }
            if comparable && reference.size == candidate.size {
                "digest"
            } else {
                ""
            }
        })
        .collect())
}

pub fn run(action: &str) -> Result<()> {
    let mut data = Vec::new();
    io::stdin()
        .take((4 * MIB + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > 4 * MIB {
        return Err("检查记录超出上限".into());
    }
    let result = match action {
        "smart" => smart(&serde_json::from_slice(&data)?),
        "gap-map" => project(serde_json::from_slice(&data)?)?,
        _ => {
            let (reference, choices) = serde_json::from_slice(&data)?;
            json!(related(reference, choices)?)
        }
    };
    println!("{result}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_join_by_family_without_matching_empty_labels() {
        let item = |name: &str, ext: &str| Version {
            names: vec![(name.to_owned(), ext.to_owned())],
            inode: None,
            size: 99,
        };
        let mut reference = item("", "txt");
        reference.inode = Some((7, 1));
        reference.names.push(("旧名".into(), "docx".into()));
        let mut linked = item("旧名", "wps");
        linked.inode = reference.inode;
        assert_eq!(
            related(
                reference,
                vec![
                    linked,
                    item("旧名", "wps"),
                    item("", "txt"),
                    item("旧名", "csv")
                ]
            )
            .unwrap(),
            ["同一 inode 线索", "同名同类，待核对", "digest", ""]
        );
        let mut excess = item("a", "txt");
        excess.names.resize(18, (String::new(), String::new()));
        assert!(related(excess, vec![]).is_err());
    }
}
