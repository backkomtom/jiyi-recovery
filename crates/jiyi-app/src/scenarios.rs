//! Pure wizard recommendations. Empty types means all signatures. The scope
//! uses relative byte offsets; discovery requires selecting a volume afterwards.
use super::formats::Scope;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Deleted,
    Trash,
    Recursive,
    Formatted,
    Reinstalled,
    Lost,
    Corrupt,
    Removable,
}
pub const ALL: [Scenario; 8] = [
    Scenario::Deleted,
    Scenario::Trash,
    Scenario::Recursive,
    Scenario::Formatted,
    Scenario::Reinstalled,
    Scenario::Lost,
    Scenario::Corrupt,
    Scenario::Removable,
];
pub struct Preset {
    pub title: &'static str,
    pub mode: &'static str,
    pub scope: Scope,
    pub image_first: bool,
    pub next: &'static str,
    pub hint: &'static str,
}
pub fn constrain(mode: &str, fs: &str, quick: bool, free: bool) -> &'static str {
    match mode {
        "free" if free && fs.eq_ignore_ascii_case("ext4") => "free",
        "quick"
            if quick
                && [
                    "ext2", "ext3", "ext4", "NTFS", "FAT12", "FAT16", "FAT32", "exFAT", "APFS",
                    "HFS+", "XFS", "F2FS", "Btrfs",
                ]
                .iter()
                .any(|s| s.eq_ignore_ascii_case(fs)) =>
        {
            "quick"
        }
        "discover" => "discover",
        _ => "deep",
    }
}
pub fn preset(s: Scenario, fs: &str, quick: bool, free: bool) -> Preset {
    use Scenario::*;
    let (title, mode, image_first, next, hint) = match s {
        Deleted => (
            "误删文件",
            "quick",
            false,
            "按原路径和修改时间筛选，找不到时再深扫",
            "尽快停止向来源写入，恢复到另一块磁盘。",
        ),
        Trash => (
            "清空回收站",
            "quick",
            false,
            "查看回收站目录和历史名称",
            "深扫后可搜索 trashinfo，预览原路径和移入时间。",
        ),
        Recursive => (
            "rm -rf 删除",
            "free",
            true,
            "完成后核对原名和目录树",
            "先保留分区镜像，日志和已释放块可能很快被覆盖。",
        ),
        Formatted => (
            "格式化分区",
            "deep",
            true,
            "按类型预览并核验文件",
            "格式化可能清除目录和分配记录。",
        ),
        Reinstalled => (
            "重装系统",
            "discover",
            true,
            "优先检查旧卷，再扫描全部区域",
            "从其他介质启动，避免系统继续覆盖旧数据。",
        ),
        Lost => (
            "分区丢失",
            "discover",
            true,
            "选择识别出的卷并核对容量和目录",
            "请保留整盘镜像，避免重建分区表。",
        ),
        Corrupt => (
            "文件损坏或乱码",
            "deep",
            true,
            "对比多个版本并检查内容",
            "办公文档还可以检查 WPS 本地历史备份。",
        ),
        Removable => (
            "U 盘或内存卡恢复",
            "quick",
            true,
            "检查目录和相机文件，必要时全区深扫",
            "频繁断连或出现读取错误时优先制作镜像。",
        ),
    };
    let mode = constrain(mode, fs, quick, free);
    let mut scope = Scope::default();
    if mode == "deep" && s == Removable {
        scope.align = 512
    }
    Preset {
        title,
        mode,
        image_first,
        scope,
        next,
        hint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eight_scenarios_have_distinct_titles_and_expected_defaults() {
        assert_eq!(ALL.len(), 8);
        let mut titles = std::collections::HashSet::new();
        for scenario in ALL {
            let p = preset(scenario, "ext4", true, true);
            assert!(titles.insert(p.title), "duplicate {}", p.title);
            assert!(!p.next.is_empty());
            assert!(!p.hint.is_empty());
            assert_eq!(p.scope, Scope::default());
        }
        let cases = [
            (Scenario::Deleted, "quick", false),
            (Scenario::Trash, "quick", false),
            (Scenario::Recursive, "free", true),
            (Scenario::Formatted, "deep", true),
            (Scenario::Reinstalled, "discover", true),
            (Scenario::Lost, "discover", true),
            (Scenario::Corrupt, "deep", true),
            (Scenario::Removable, "quick", true),
        ];
        for (s, mode, image_first) in cases {
            let p = preset(s, "ext4", true, true);
            assert_eq!(p.mode, mode, "{:?}", s);
            assert_eq!(p.image_first, image_first, "{:?}", s);
        }
    }

    #[test]
    fn constrain_adapts_to_volume_capabilities() {
        assert_eq!(constrain("quick", "ext4", true, true), "quick");
        assert_eq!(constrain("quick", "ntfs", true, false), "quick");
        assert_eq!(constrain("quick", "FAT32", true, false), "quick");
        assert_eq!(constrain("quick", "btrfs", true, false), "quick");
        assert_eq!(constrain("quick", "xfs", true, false), "quick");
        assert_eq!(constrain("quick", "f2fs", true, false), "quick");
        assert_eq!(constrain("quick", "zfs", true, true), "deep");
        assert_eq!(constrain("quick", "ext4", false, true), "deep");
        assert_eq!(constrain("free", "ext4", true, true), "free");
        assert_eq!(constrain("free", "ext4", true, false), "deep");
        assert_eq!(constrain("free", "ntfs", true, true), "deep");
        assert_eq!(constrain("discover", "ext4", false, false), "discover");
        assert_eq!(constrain("deep", "ext4", true, true), "deep");
        assert_eq!(constrain("unknown", "ext4", true, true), "deep");
        // 场景在能力不足时回退到 deep，移动存储回退时采用 512 字节对齐。
        assert_eq!(preset(Scenario::Deleted, "ext4", false, true).mode, "deep");
        assert_eq!(preset(Scenario::Recursive, "ntfs", true, true).mode, "deep");
        let p = preset(Scenario::Removable, "ext4", false, true);
        assert_eq!(p.mode, "deep");
        assert_eq!(p.scope.align, 512);
        assert_eq!(
            p.scope,
            Scope {
                align: 512,
                ..Scope::default()
            }
        );
        let p = preset(Scenario::Removable, "ext4", true, false);
        assert_eq!(p.mode, "quick");
        assert_eq!(p.scope.align, 0);
        // 发现类场景始终由分区查找承接。
        assert_eq!(preset(Scenario::Lost, "zfs", false, false).mode, "discover");
        assert_eq!(
            preset(Scenario::Reinstalled, "zfs", false, false).mode,
            "discover"
        );
    }
}
