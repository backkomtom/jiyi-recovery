//! Write the full tree in directory order using just row references and the
//! current stack. Names in filesystem records are untrusted display text.
use super::*;
use html::escaped;
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

fn section(h: &Hit) -> &'static str {
    match h.path_state.as_str() {
        "full" => "原目录",
        "partial" => "部分路径",
        _ => "未找到原路径",
    }
}
fn order(h: &Hit) -> (&str, &str, Cow<'_, str>, usize) {
    let group = if h.path_state == "unknown" {
        h.ext.as_str()
    } else {
        ""
    };
    // 有效候选名称不含 NUL。用它替代分隔符，排序与逐级比较路径分量等价。
    let key = if h.name.contains('/') {
        Cow::Owned(h.name.replace('/', "\0"))
    } else {
        Cow::Borrowed(h.name.as_str())
    };
    (&h.path_state, group, key, h.id)
}

fn directory_order(
    rows: &[Hit],
    mut check: impl FnMut() -> Result<()>,
) -> Result<impl Iterator<Item = &Hit>> {
    const CHUNK: usize = 1024;
    check()?;
    let mut items = Vec::new();
    items.try_reserve_exact(rows.len())?;
    let mut heads = BinaryHeap::new();
    // 每块单独排序，合并时仅保存各块当前行的排序键。
    for block in rows.chunks(CHUNK) {
        check()?;
        let i = items.len();
        items.extend(block.iter());
        items[i..].sort_by_cached_key(|h| order(h));
        heads.push(Reverse((order(items[i]), i)));
    }
    check()?;
    Ok(std::iter::from_fn(move || {
        let Reverse((_, i)) = heads.pop()?;
        let next = i + 1;
        if !next.is_multiple_of(CHUNK) && next < items.len() {
            heads.push(Reverse((order(items[next]), next)));
        }
        Some(items[i])
    }))
}

pub fn save(rows: &[Hit], root: &Path) -> Result<()> {
    let items = directory_order(rows, running)?;
    atomic_new(&root.join("directory.html"), |file| {
        let mut out = io::BufWriter::new(file);
        html::start_document(&mut out, "候选目录")?;
        write!(
            out,
            "<p>共 {} 项。展开目录可查看候选编号、文件名、大小与恢复等级。</p></header>",
            rows.len()
        )?;
        let mut stack: Vec<&str> = Vec::new();
        for h in items {
            running()?;
            let mut nodes = vec![section(h)];
            let leaf = if h.path_state == "unknown" {
                nodes.push(if h.ext.is_empty() {
                    "无扩展名"
                } else {
                    &h.ext
                });
                h.name.as_str()
            } else {
                let mut parts = h.name.trim_start_matches('/').splitn(65, '/').peekable();
                loop {
                    let part = parts.next().unwrap_or("");
                    if parts.peek().is_none() {
                        break part;
                    }
                    if !part.is_empty() {
                        nodes.push(part);
                    }
                }
            };
            let common = stack.iter().zip(&nodes).take_while(|(a, b)| a == b).count();
            for _ in common..stack.len() {
                write!(out, "</details>")?;
            }
            for (i, name) in nodes.iter().enumerate().skip(common) {
                let open = if i == 0 { " open" } else { "" };
                write!(out, "<details{open}><summary>{}</summary>", escaped(name))?;
            }
            write!(
                out,
                "<div class=\"item\"><small>#{}</small><span>{}</span><small>{}</small><b>{}</b></div>",
                h.id,
                escaped(leaf),
                human(h.size),
                escaped(&h.grade)
            )?;
            stack = nodes;
        }
        for _ in stack {
            write!(out, "</details>")?;
        }
        out.write_all(b"</main></body></html>")?;
        out.flush()?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_tree_preserves_path_order_and_can_stop_between_blocks() {
        let rows: Vec<_> = (0..3500)
            .rev()
            .map(|id| Hit {
                name: format!("root/{}/{}", id % 17, id % 23),
                id,
                ..Hit::default()
            })
            .collect();
        let mut expected: Vec<_> = rows.iter().collect();
        expected.sort_unstable_by(|a, b| {
            a.name
                .split('/')
                .cmp(b.name.split('/'))
                .then(a.id.cmp(&b.id))
        });
        let sorted = directory_order(&rows, || Ok(())).unwrap();
        assert!(sorted.map(|h| h.id).eq(expected.iter().map(|h| h.id)));
        let mut checks = 0;
        let stopped = directory_order(&rows, || {
            checks += 1;
            if checks == 3 {
                Err("任务已停止".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(stopped.err().unwrap().to_string(), "任务已停止");
    }
}
