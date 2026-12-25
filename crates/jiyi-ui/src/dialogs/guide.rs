//! 四步恢复指引。各步共享标题图、导航和操作栏，内容区按文字实际高度排版。

use super::*;

struct Step {
    tab: &'static str,
    title: &'static str,
    tips: [(Icon, &'static str, &'static str); 3],
}

const STEPS: [Step; 4] = [
    Step {
        tab: "选择来源",
        title: "先保护原盘，再选择来源",
        tips: [
            (
                Icon::Shield,
                "停止向原盘写入",
                "扫描时只读访问来源。如果数据很重要，建议先把原盘镜像保存到另一块磁盘。",
            ),
            (
                Icon::Drive,
                "选择文件原来所在的位置",
                "在“磁盘与分区”中选中整盘或分区，也可以打开镜像、虚拟磁盘或 RAID 阵列。",
            ),
            (
                Icon::Wps,
                "找回办公文档的旧版本",
                "打开顶栏的“WPS 历史备份”，按文件名和备份时间查找需要的版本。",
            ),
        ],
    },
    Step {
        tab: "扫描文件",
        title: "从快速扫描开始",
        tips: [
            (
                Icon::Quick,
                "保留原名和目录",
                "选择“快速扫描”，按目录记录查找文件。分区丢失时，先用“查找分区”。",
            ),
            (
                Icon::Layers,
                "补查遗漏的文件",
                "目录损坏时，可深度扫描全部区域。对于 ext4 分区，也可以只扫描空闲块。",
            ),
            (
                Icon::Sliders,
                "缩小扫描范围",
                "在“深扫选项”中勾选文件格式，还可以指定扫描的字节范围和起始对齐。",
            ),
        ],
    },
    Step {
        tab: "恢复文件",
        title: "先预览，再另存到其他磁盘",
        tips: [
            (
                Icon::Eye,
                "确认文件内容",
                "按类型或原目录筛选结果，点击文件，在右侧查看预览、恢复依据和十六进制内容。",
            ),
            (
                Icon::Folder,
                "选择安全的保存位置",
                "勾选文件，点击“恢复所选文件”，把副本保存到另一块物理磁盘，避免覆盖原数据。",
            ),
            (
                Icon::Save,
                "稍后继续扫描",
                "退出前手动保存 .jiyi 会话。下次点击“载入会话”，连接同一来源继续扫描。",
            ),
        ],
    },
    Step {
        tab: "校验副本",
        title: "核对副本和文件内容",
        tips: [
            (
                Icon::CheckCircle,
                "检查副本是否发生变化",
                "打开“校验恢复结果”，选择恢复目录或 manifest.json，核对 SHA-256 或 SM3 摘要。",
            ),
            (
                Icon::FileText,
                "用原应用打开文件",
                "校验通过表示副本与导出时一致。请打开重要文件，逐一确认内容是否完整。",
            ),
            (
                Icon::Monitor,
                "安装版可检查更新，Live 模式暂停更新",
                "主题与日志只在本次运行中保留。手动保存的会话和恢复副本写入你选择的磁盘。",
            ),
        ],
    },
];

impl App {
    pub(super) fn guide_modal(&mut self, ui: &mut Ui, cx: &Cx) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let step = self.guide_step.min(STEPS.len() - 1);
        self.guide_step = step;
        if banner(ui, cx, step) {
            self.close_modal();
        }
        ui.add_space(16.0);
        segmented(
            ui,
            cx,
            "guide-steps",
            &mut self.guide_step,
            &STEPS.each_ref().map(|s| s.tab),
            0.0,
            44.0,
        );
        ui.add_space(6.0);
        for (icon, heading, description) in STEPS[step].tips {
            ui.add_space(12.0);
            tip(ui, cx, icon, heading, description);
        }
        ui.add_space(18.0);
        divider(ui, cx.pal);
        ui.add_space(15.0);
        row(ui, 10.0, |ui| {
            if Btn::ghost("跳过指引")
                .height(40.0)
                .size(13.5)
                .pad(12.0)
                .tip("可随时点击顶栏的书本图标重新查看")
                .show(ui, cx)
                .clicked()
            {
                self.guide_step = 0;
                self.close_modal();
                self.toast(Tone::Info, "已跳过新手指引，可从顶栏书本图标再次查看");
            }
            right_aligned(ui, |ui| {
                let last = step + 1 == STEPS.len();
                let next = if last {
                    Btn::primary("开始使用")
                } else {
                    Btn::primary("下一步").trailing(Icon::ArrowRight)
                };
                if next
                    .height(40.0)
                    .min_width(110.0)
                    .size(14.0)
                    .show(ui, cx)
                    .clicked()
                {
                    if last {
                        self.guide_step = 0;
                        self.close_modal();
                    } else {
                        self.guide_step = step + 1;
                    }
                }
                if step > 0
                    && Btn::secondary("上一步")
                        .height(40.0)
                        .min_width(92.0)
                        .size(14.0)
                        .show(ui, cx)
                        .clicked()
                {
                    self.guide_step = step - 1;
                }
            });
        });
        if step != self.guide_step {
            ui.ctx().request_repaint();
        }
    }
}

fn banner(ui: &mut Ui, cx: &Cx, step: usize) -> bool {
    let pal = cx.pal;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 116.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let texture = cx.assets.platters(ui.ctx(), pal.dark);
    let art_width = rect.height() * 3.25;
    let crop = (1.0 - rect.height() * texture.aspect_ratio() / art_width) * 0.5;
    let uv = Rect::from_min_max(
        Pos2::new(1.0 - rect.width() / art_width, crop),
        Pos2::new(1.0, 1.0 - crop),
    );
    painter.add(
        egui::epaint::RectShape::filled(rect, R_LG, Color32::WHITE).with_texture(texture.id(), uv),
    );
    painter.rect_stroke(
        rect,
        R_LG,
        Stroke::new(1.0_f32, pal.border),
        egui::StrokeKind::Inside,
    );
    cx.assets.paint(
        &painter,
        Icon::Book,
        rect.min + Vec2::new(33.0, 36.0),
        18.0,
        pal.primary,
    );
    painter.text(
        rect.min + Vec2::new(50.0, 36.0),
        Align2::LEFT_CENTER,
        format!(
            "辑佚数据恢复  ·  新手指引    {} / {}",
            step + 1,
            STEPS.len()
        ),
        font_medium(13.5),
        pal.primary,
    );
    painter.text(
        rect.min + Vec2::new(24.0, 75.0),
        Align2::LEFT_CENTER,
        STEPS[step].title,
        font_semi(24.0),
        pal.text,
    );
    let close =
        Rect::from_center_size(rect.right_top() + Vec2::new(-28.0, 28.0), Vec2::splat(32.0));
    painter.rect_filled(close, 9.0, pal.card);
    overlay_ui(ui, close, Layout::top_down(Align::Min), |ui| {
        icon_btn(ui, cx, Icon::X, "关闭", 32.0, false, true).clicked()
    })
}

fn tip(ui: &mut Ui, cx: &Cx, icon: Icon, heading: &str, description: &str) {
    let pal = cx.pal;
    let width = ui.available_width();
    let heading = ui
        .painter()
        .layout_no_wrap(heading.to_owned(), font_semi(15.0), pal.text);
    let body = ui.painter().layout(
        description.to_owned(),
        font(14.0),
        pal.text_soft,
        width - 68.0,
    );
    let text_height = heading.size().y + 4.0 + body.size().y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, text_height.max(46.0)), Sense::hover());
    let painter = ui.painter_at(rect);
    let badge =
        Rect::from_center_size(rect.left_center() + Vec2::new(26.0, 0.0), Vec2::splat(40.0));
    painter.rect_filled(badge, R_MD, pal.primary_soft);
    cx.assets
        .paint(&painter, icon, badge.center(), 21.0, pal.primary);
    let top = rect.left_center() + Vec2::new(60.0, -text_height * 0.5);
    let body_origin = top + Vec2::new(0.0, heading.size().y + 4.0);
    painter.galley(top, heading, pal.text);
    painter.galley(body_origin, body, pal.text_soft);
}
