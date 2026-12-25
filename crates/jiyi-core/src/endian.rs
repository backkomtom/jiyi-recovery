pub fn u16le(b: &[u8], p: usize) -> usize {
    b.get(p..p + 2)
        .map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap()) as usize)
}
pub fn le(b: &[u8], p: usize) -> usize {
    b.get(p..p + 4)
        .map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()) as usize)
}
pub fn be(b: &[u8], p: usize) -> usize {
    b.get(p..p + 4)
        .map_or(0, |x| u32::from_be_bytes(x.try_into().unwrap()) as usize)
}
pub fn wide(b: &[u8], p: usize) -> usize {
    le(b, p) | le(b, p + 4) << 32
}
