use super::*;

// Read only the candidate lines. The bytes following EOF may be binary.
fn line<'a>(data: &'a [u8], pos: &mut usize, last: bool) -> Option<&'a [u8]> {
    let tail = data.get(*pos..)?;
    let n = tail
        .iter()
        .position(|&v| v == b'\n')
        .or_else(|| last.then_some(tail.len()))?;
    if n > 65536 || tail[..n].contains(&0) {
        return None;
    }
    *pos += n + usize::from(n < tail.len());
    Some(tail[..n].trim_ascii())
}

pub(super) fn dxf(data: &[u8], last: bool) -> Option<Hit> {
    let mut pos = 0;
    let mut section = false;
    let mut content = false;
    let mut entities = false;
    while pos < data.len() {
        let code = line(data, &mut pos, last)?;
        if code.is_empty() || code.len() > 4 || !code.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let text = line(data, &mut pos, last)?;
        match (code, text) {
            (b"0", b"SECTION") if !section => {
                if line(data, &mut pos, last)? != b"2" {
                    return None;
                }
                let name = line(data, &mut pos, last)?;
                if !matches!(
                    name,
                    b"HEADER"
                        | b"CLASSES"
                        | b"TABLES"
                        | b"BLOCKS"
                        | b"ENTITIES"
                        | b"OBJECTS"
                        | b"THUMBNAILIMAGE"
                        | b"ACDSDATA"
                ) {
                    return None;
                }
                section = true;
                entities |= name == b"ENTITIES";
            }
            (b"0", b"ENDSEC") if section => section = false,
            (b"0", b"EOF") if !section && content && entities => {
                return hit("dxf", pos, "DXF 组码、实体区段与 EOF 闭合")
            }
            (b"0", b"SECTION" | b"ENDSEC" | b"EOF") => return None,
            (b"999", _) => (),
            _ if section => content = true,
            _ => return None,
        }
    }
    None
}

pub(super) fn step(data: &[u8], last: bool) -> Option<Hit> {
    let mut pos = 0;
    let mut state = 0;
    let mut schema = false;
    let mut entity = false;
    while pos < data.len() {
        let text = line(data, &mut pos, last)?;
        match (state, text) {
            (_, b"") => (),
            (0, b"ISO-10303-21;") | (1, b"HEADER;") | (3, b"DATA;") => state += 1,
            (2, b"ENDSEC;") if schema => state = 3,
            (4, b"ENDSEC;") if entity => state = 5,
            (5, b"END-ISO-10303-21;") => {
                return hit("step", pos, "STEP 模式声明、数据段与结束标记")
            }
            (_, b"ENDSEC;" | b"END-ISO-10303-21;" | b"DATA;" | b"HEADER;") => return None,
            (2, _) => schema |= text.starts_with(b"FILE_SCHEMA"),
            (4, _) => {
                entity |= text.starts_with(b"#")
                    && text.get(1).is_some_and(u8::is_ascii_digit)
                    && text.contains(&b'=')
            }
            _ => return None,
        }
    }
    None
}

#[test]
fn drawings_require_balanced_sections() {
    let cad = b"  0\r\nSECTION\r\n  2\r\nENTITIES\r\n0\r\nLINE\r\n0\r\nENDSEC\r\n0\r\nEOF\r\n";
    assert_eq!(dxf(cad, true).unwrap().n, cad.len());
    assert!(dxf(&cad[..cad.len() - 7], true).is_none());
    let model=b"ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('A'));\nENDSEC;\nDATA;\n#1=DIRECTION('',(0.,0.,1.));\nENDSEC;\nEND-ISO-10303-21;\n";
    assert_eq!(step(model, true).unwrap().n, model.len());
    assert!(step(&model[..model.len() - 8], true).is_none());
}

fn vector(line: &[u8], tag: &str) -> Option<()> {
    let mut fields = std::str::from_utf8(line)
        .ok()?
        .strip_prefix(tag)?
        .split_ascii_whitespace();
    for _ in 0..3 {
        if !fields.next()?.parse::<f64>().ok()?.is_finite() {
            return None;
        }
    }
    fields.next().is_none().then_some(())
}

pub(super) fn stl(data: &[u8], last: bool) -> Option<Hit> {
    let mut pos = 0;
    let name = line(data, &mut pos, last)?
        .strip_prefix(b"solid")?
        .trim_ascii();
    for i in 0..1_000_000 {
        let record = line(data, &mut pos, last)?;
        if let Some(end) = record.strip_prefix(b"endsolid") {
            if i == 0 || !end.trim_ascii().is_empty() && end.trim_ascii() != name {
                return None;
            }
            return hit("stl", pos, "ASCII STL 三角面法线、三个顶点和实体闭合");
        }
        vector(record, "facet normal ")?;
        if line(data, &mut pos, last)? != b"outer loop" {
            return None;
        }
        for _ in 0..3 {
            vector(line(data, &mut pos, last)?, "vertex ")?;
        }
        if line(data, &mut pos, last)? != b"endloop" || line(data, &mut pos, last)? != b"endfacet" {
            return None;
        }
    }
    None
}

pub(super) fn eps(data: &[u8], last: bool) -> Option<Hit> {
    let mut pos = 0;
    let first = line(data, &mut pos, last)?;
    let mut illustrator = find(first, b"Adobe Illustrator").is_some();
    let eps = find(first, b"EPSF-").is_some();
    let mut bounds = false;
    let mut nested = 0usize;
    while pos < data.len() {
        let record = line(data, &mut pos, last)?;
        if record.starts_with(b"%%BeginDocument") {
            nested += 1;
        }
        if record.starts_with(b"%%EndDocument") {
            nested = nested.checked_sub(1)?;
        }
        if nested > 0 {
            continue;
        }
        if record.starts_with(b"%%Creator:") {
            illustrator |= find(record, b"Illustrator").is_some();
        }
        if let Some(boxes) = record.strip_prefix(b"%%BoundingBox:") {
            let coords = std::str::from_utf8(boxes).ok()?.split_ascii_whitespace();
            bounds |=
                coords.clone().count() == 4 && coords.into_iter().all(|x| x.parse::<i32>().is_ok());
        }
        if record == b"%%EOF" && bounds && (eps || illustrator) {
            return hit(
                if illustrator { "ai" } else { "eps" },
                pos,
                "PostScript 类型、图框坐标与结束标记吻合",
            );
        }
    }
    None
}
