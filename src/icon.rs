//! 程序图标的画法：圆角方块上一个取景框，框里一叠错开的卡片——连续截图、攒在一起。
//! 托盘图标运行时用它现画；调试版还能导出多尺寸 .ico：`screen-basket --make-icon assets\icon.ico`

#[cfg(debug_assertions)]
use std::path::Path;

use windows::core::*;
#[cfg(debug_assertions)]
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Imaging::*;

use crate::gfx::*;
use crate::util::*;

#[cfg(debug_assertions)]
const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

#[cfg(debug_assertions)]
pub fn export(g: &Gfx, out: &Path) -> Result<()> {
    let mut entries = Vec::new();
    for n in SIZES {
        let bmp = render(g, n)?;
        // 256 用 PNG 压缩；小尺寸用传统位图，老程序也认得
        let data = if n >= 256 {
            let png = unsafe { encode_png(g, &bmp)? };
            // 顺便存一份 PNG，README 里用
            let _ = std::fs::write(out.with_extension("png"), &png);
            png
        } else {
            unsafe { dib(g, &bmp, n)? }
        };
        entries.push((n, data));
    }
    std::fs::write(out, pack_ico(&entries)).map_err(|_| Error::from(E_FAIL))?;
    // 托盘图标预览（浅色/深色任务栏 × 有无角标）写到临时目录，方便核对，不进仓库
    let dir = std::env::temp_dir().join("screen-basket-tray");
    let _ = std::fs::create_dir_all(&dir);
    println!("托盘预览：{}", dir.display());
    for size in [16u32, 20, 24, 32] {
        for (light, tag) in [(true, "light"), (false, "dark")] {
            for dot in [false, true] {
                let bmp = crate::tray::render(g, size, light, dot)?;
                let png = unsafe { encode_png(g, &bmp)? };
                let name = format!("tray-{size}-{tag}{}.png", if dot { "-dot" } else { "" });
                let _ = std::fs::write(dir.join(name), png);
            }
        }
    }
    Ok(())
}

/// 渲染一个尺寸。图案按 256×256 的坐标来画，再整体缩放
pub fn render(g: &Gfx, n: u32) -> Result<IWICBitmap> {
    unsafe {
        let bmp = g.wic.CreateBitmap(n, n, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let rt = g
            .d2d
            .CreateWicBitmapRenderTarget(&bmp, &rt_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ALPHA_MODE_PREMULTIPLIED))?;
        let k = n as f32 / 256.0;
        rt.BeginDraw();
        rt.Clear(Some(&rgba(0, 0.0)));
        rt.SetTransform(&scale_at(k, 0.0, 0.0));
        draw(g, &rt, n <= 24)?;
        rt.EndDraw(None, None)?;
        Ok(bmp)
    }
}

// 配色：石墨底板、白色取景框、蓝色卡片
const TILE: (u32, u32) = (0x4A4A4F, 0x1C1C1E);
const BRACKET: u32 = 0xFFFFFF;
const CARD_BACK: u32 = 0x5E5E63;
const CARD_MID: u32 = 0x8E8E93;
const CARD_FRONT: (u32, u32) = (0x3D9BFF, 0x0A6CF0);
const GLYPH: u32 = 0xFFFFFF;

/// 图案：取景框的四个角，框里一叠错开的卡片（最前面一张是图片）
unsafe fn draw(g: &Gfx, rt: &ID2D1RenderTarget, small: bool) -> Result<()> {
    let br = rt.CreateSolidColorBrush(&rgba(0, 1.0), None)?;

    // 底板：圆角方块；小尺寸铺满
    let tile = if small { Rect::new(4.0, 4.0, 248.0, 248.0) } else { Rect::new(14.0, 14.0, 228.0, 228.0) };
    let rad = if small { 48.0 } else { 54.0 };
    let fill = linear(rt, (0.0, tile.y), (0.0, tile.b()), &[(0.0, TILE.0, 1.0), (1.0, TILE.1, 1.0)])?;
    rt.FillRoundedRectangle(&tile.rr(rad), &fill);
    if !small {
        let sheen = linear(rt, (0.0, tile.y), (0.0, tile.y + 110.0), &[(0.0, 0xFFFFFF, 0.14), (1.0, 0xFFFFFF, 0.0)])?;
        rt.FillRoundedRectangle(&tile.rr(rad), &sheen);
    }

    // 取景框四个角
    let (lo, hi, arm, sw) = if small { (36.0, 220.0, 52.0, 24.0) } else { (54.0, 202.0, 36.0, 13.0) };
    br.SetColor(&rgba(BRACKET, 1.0));
    for (x, y, dx, dy) in [(lo, lo, 1.0, 1.0), (hi, lo, -1.0, 1.0), (lo, hi, 1.0, -1.0), (hi, hi, -1.0, -1.0)] {
        let corner = g.path(|s| {
            s.BeginFigure(pt(x, y + dy * arm), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddLine(pt(x, y));
            s.AddLine(pt(x + dx * arm, y));
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        })?;
        rt.DrawGeometry(&corner, &br, sw, &g.round);
    }

    // 卡片：从后往前，往右下错开
    let (cw, ch, step, cards): (f32, f32, f32, &[u32]) =
        if small { (118.0, 90.0, 0.0, &[]) } else { (82.0, 62.0, 14.0, &[CARD_BACK, CARD_MID]) };
    let front_c = if small { (128.0, 128.0) } else { (128.0 + step, 130.0 + step) };
    for (i, &c) in cards.iter().enumerate() {
        let back_steps = (cards.len() - i) as f32;
        let cc = (front_c.0 - step * back_steps, front_c.1 - step * back_steps);
        card(rt, &br, cc, (cw, ch), c, c)?;
    }
    let front = card(rt, &br, front_c, (cw, ch), CARD_FRONT.0, CARD_FRONT.1)?;

    // 最前面那张画上太阳和山
    let m = cw * 0.16;
    let pic = Rect::new(front.x + m, front.y + m, front.w - m * 2.0, front.h - m * 2.0);
    br.SetColor(&rgba(GLYPH, 1.0));
    rt.FillEllipse(&circle(pic.x + pic.w * 0.2, pic.y + pic.h * 0.22, pic.h * 0.17), &br);
    let hills = g.path(|s| {
        let q = |fx: f32, fy: f32| pt(pic.x + pic.w * fx, pic.y + pic.h * fy);
        s.BeginFigure(q(0.0, 1.0), D2D1_FIGURE_BEGIN_FILLED);
        s.AddLine(q(0.36, 0.38));
        s.AddLine(q(0.62, 0.8));
        s.AddLine(q(0.78, 0.56));
        s.AddLine(q(1.0, 1.0));
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    })?;
    rt.FillGeometry(&hills, &br, None);
    Ok(())
}

/// 一张圆角卡片，带一点投影，返回卡片矩形
unsafe fn card(rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush, c: (f32, f32), size: (f32, f32), top: u32, bottom: u32) -> Result<Rect> {
    let r = Rect::new(c.0 - size.0 / 2.0, c.1 - size.1 / 2.0, size.0, size.1);
    br.SetColor(&rgba(0, 0.22));
    rt.FillRoundedRectangle(&r.offset(0.0, 4.0).rr(10.0), br);
    let fill = linear(rt, (0.0, r.y), (0.0, r.b()), &[(0.0, top, 1.0), (1.0, bottom, 1.0)])?;
    rt.FillRoundedRectangle(&r.rr(10.0), &fill);
    Ok(r)
}

unsafe fn linear(rt: &ID2D1RenderTarget, a: (f32, f32), b: (f32, f32), list: &[(f32, u32, f32)]) -> Result<ID2D1LinearGradientBrush> {
    let stops: Vec<D2D1_GRADIENT_STOP> =
        list.iter().map(|&(position, c, al)| D2D1_GRADIENT_STOP { position, color: rgba(c, al) }).collect();
    let col = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(a.0, a.1), endPoint: pt(b.0, b.1) };
    rt.CreateLinearGradientBrush(&props, None, &col)
}

#[cfg(debug_assertions)]
/// ICO 里的传统位图：BITMAPINFOHEADER（高度写两倍）+ 自下而上的 BGRA + 全零的 AND 掩码
unsafe fn dib(g: &Gfx, src: &IWICBitmap, n: u32) -> Result<Vec<u8>> {
    let conv = g.wic.CreateFormatConverter()?;
    conv.Initialize(src, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let stride = n * 4;
    let mut px = vec![0u8; (stride * n) as usize];
    conv.CopyPixels(std::ptr::null(), stride, &mut px)?;
    let mask_stride = n.div_ceil(32) * 4;
    let mut out = Vec::new();
    for v in [40u32, n, n * 2] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    for _ in 0..6 {
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    for row in (0..n as usize).rev() {
        out.extend_from_slice(&px[row * stride as usize..(row + 1) * stride as usize]);
    }
    out.resize(out.len() + (mask_stride * n) as usize, 0);
    Ok(out)
}

#[cfg(debug_assertions)]
unsafe fn encode_png(g: &Gfx, src: &IWICBitmap) -> Result<Vec<u8>> {
    let tmp = std::env::temp_dir().join(format!("screen-basket-icon-{}.png", std::process::id()));
    let stream = g.wic.CreateStream()?;
    stream.InitializeFromFilename(&HSTRING::from(tmp.to_string_lossy().as_ref()), GENERIC_WRITE.0)?;
    let enc = g.wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
    enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
    let mut frame: Option<IWICBitmapFrameEncode> = None;
    let mut bag = None;
    enc.CreateNewFrame(&mut frame, &mut bag)?;
    let frame = frame.ok_or_else(|| Error::from(E_FAIL))?;
    frame.Initialize(None)?;
    let (mut w, mut h) = (0u32, 0u32);
    src.GetSize(&mut w, &mut h)?;
    frame.SetSize(w, h)?;
    // PNG 要非预乘的 BGRA
    let mut fmt = GUID_WICPixelFormat32bppBGRA;
    frame.SetPixelFormat(&mut fmt)?;
    let conv = g.wic.CreateFormatConverter()?;
    conv.Initialize(src, &fmt, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    frame.WriteSource(&conv, std::ptr::null())?;
    frame.Commit()?;
    enc.Commit()?;
    drop((frame, enc, stream));
    let bytes = std::fs::read(&tmp).map_err(|_| Error::from(E_FAIL))?;
    let _ = std::fs::remove_file(&tmp);
    Ok(bytes)
}

#[cfg(debug_assertions)]
/// ICO 容器：文件头 + 目录 + 每个尺寸一张图
fn pack_ico(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * entries.len() as u32;
    for (n, data) in entries {
        let d = if *n >= 256 { 0 } else { *n as u8 };
        out.extend_from_slice(&[d, d, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in entries {
        out.extend_from_slice(data);
    }
    out
}
