//! 扫描结果与 WPS 备份共用的预览栏。仅排版当前标签页的内容。

use super::*;

const ACTION_HEIGHT: f32 = 32.0;

pub(super) fn show(app: &App, ui: &mut Ui, cx: &Cx) -> (usize, Option<ListAct>) {
    let pal = cx.pal;
    let preview = &app.preview;
    let wps = app.wps_mode();
    let mut tab = preview.tab;
    let Some(hit) = preview
        .hit
        .and_then(|i| app.session.as_ref()?.index.rows.get(i))
    else {
        let (icon, title, hint) = if wps {
            (
                Icon::Wps,
                "备份版本详情",
                "单击左侧备份查看正文、恢复依据与十六进制",
            )
        } else {
            (
                Icon::FileGeneric,
                "文件详情",
                "单击左侧文件查看预览、恢复依据与十六进制",
            )
        };
        let height = ui.available_height();
        empty_state_centered(ui, cx, height, icon, title, hint);
        return (tab, None);
    };

    row(ui, 10.0, |ui| {
        let icon = Icon::for_ext(&hit.ext);
        let tint = icon.file_tint(pal);
        icon_badge(ui, cx, icon, 38.0, tint, theme::tint_alpha(tint, 0.12));
        col(ui, 2.0, |ui| {
            let width = ui.available_width();
            path_label_w(ui, &preview.title, 14.5, Weight::Semi, pal.text, width)
                .on_hover_text(&preview.title);
            trunc(ui, &preview.summary, 11.8, Weight::Regular, pal.text_muted)
                .on_hover_text(&preview.summary_tip);
        });
    });
    ui.add_space(4.0);
    segmented(
        ui,
        cx,
        if wps {
            "wps-preview-tab"
        } else {
            "preview-tab"
        },
        &mut tab,
        &["文件预览", "恢复依据", "十六进制"],
        ui.available_width(),
        34.0,
    );
    ui.add_space(6.0);

    // 卡片内边距由 fill_card 扣除，分配内容区后 egui 还会自动插入行间距。
    let extra_gap = 8.0;
    let footer_h = ui.spacing().interact_size.y.max(ACTION_HEIGHT);
    let content_h =
        (ui.available_height() - ui.spacing().item_spacing.y - extra_gap - footer_h).max(1.0);
    let size = Vec2::new(ui.available_width(), content_h);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(12), pal.bg_soft);
    let padding = 12.0_f32.min((content_h - 1.0) * 0.5);
    let inner = rect.shrink2(Vec2::new(12.0, padding));
    overlay_ui(ui, inner, Layout::top_down(Align::Min), |ui| {
        ui.shrink_clip_rect(inner.expand(4.0).intersect(rect));
        content(ui, cx, preview, tab, wps);
    });

    ui.add_space(extra_gap);
    let enabled = !app.busy();
    let mut action = None;
    row(ui, 6.0, |ui| {
        if !wps
            && Btn::link("选择历史名称")
                .icon(Icon::Tag)
                .enabled(enabled && !hit.alternates.is_empty())
                .show(ui, cx)
                .clicked()
        {
            action = Some(ListAct::Alias);
        }
        let related = if wps {
            Btn::ghost("相关版本").height(ACTION_HEIGHT).size(12.2)
        } else {
            Btn::link("相关版本")
        };
        if related
            .icon(Icon::History)
            .enabled(enabled)
            .show(ui, cx)
            .clicked()
        {
            action = Some(ListAct::Related);
        }
        if wps {
            right_aligned(ui, |ui| {
                if Btn::ghost("另存此版本")
                    .icon(Icon::Download)
                    .height(ACTION_HEIGHT)
                    .size(12.2)
                    .enabled(enabled)
                    .show(ui, cx)
                    .clicked()
                {
                    action = Some(ListAct::SaveSingle);
                }
            });
        }
    });
    (tab, action)
}

fn content(ui: &mut Ui, cx: &Cx, preview: &PreviewState, tab: usize, wps: bool) {
    let pal = cx.pal;
    if tab == 0 {
        if let Some(texture) = preview.image.as_ref().filter(|_| preview.is_image) {
            let area = ui.available_rect_before_wrap();
            let size = texture.size_vec2();
            let scale = (area.width() / size.x).min(area.height() / size.y).min(1.0);
            let image = Rect::from_center_size(area.center(), size * scale);
            if !wps {
                ui.painter()
                    .rect_filled(image.expand(4.0), CornerRadius::same(8), pal.bg_soft2);
            }
            ui.painter().image(
                texture.id(),
                image,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            return;
        }
        if !preview.has_preview {
            let height = ui.available_height();
            empty_state_centered(ui, cx, height, Icon::Eye, "无法预览", "请另存副本后核对");
            return;
        }
    }

    let (body, size, hex) = match tab {
        0 => (&preview.text, 13.2, false),
        1 => (&preview.basis, 12.8, false),
        _ => (&preview.hex, 11.3, true),
    };
    // 十六进制每行以偏移量开头，保留完整字节列，窄栏可横向滚动。
    let area = if hex {
        ui.spacing_mut().scroll.floating = false;
        egui::ScrollArea::both()
    } else {
        egui::ScrollArea::vertical()
    };
    area.id_salt(("preview-body", wps, preview.hit, tab))
        .min_scrolled_height(1.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            selectable(ui, body, size, Weight::Regular, pal.text_soft, hex, !hex);
        });
}
