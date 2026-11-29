//! 调试用：用悬浮球同一套画法渲染出程序图标（多尺寸 PNG 打包成 .ico）。
//! 用法：`screen-basket --make-icon assets\icon.ico`

use std::path::Path;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Imaging::*;

use crate::basket::{glass_ball, BallLook};
use crate::gfx::*;
use crate::util::*;

const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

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
    std::fs::write(out, pack_ico(&entries)).map_err(|_| Error::from(E_FAIL))
}

/// 渲染一个尺寸
fn render(g: &Gfx, n: u32) -> Result<IWICBitmap> {
    unsafe {
        let bmp = g.wic.CreateBitmap(n, n, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let rt = g
            .d2d
            .CreateWicBitmapRenderTarget(&bmp, &rt_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ALPHA_MODE_PREMULTIPLIED))?;
        let half = n as f32 / 2.0;
        // 小尺寸：球铺满，光晕挤不下就不要了；大尺寸：留一圈给贴边光
        let (r, s) = if n <= 24 {
            let r = half - 0.5;
            (r, r / 25.0)
        } else {
            let s = n as f32 / 64.0;
            (25.0 * s, s)
        };
        rt.BeginDraw();
        rt.Clear(Some(&rgba(0, 0.0)));
        let br = rt.CreateSolidColorBrush(&rgba(0, 1.0), None)?;
        let look = BallLook { s, dark: true, glint: -2.356, a: 1.0, pulse: 0.0, count: None };
        glass_ball(g, &rt, &br, Rect::new(half - r, half - r, r * 2.0, r * 2.0), &look)?;
        rt.EndDraw(None, None)?;
        Ok(bmp)
    }
}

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

/// ICO 容器：文件头 + 目录 + 每个尺寸一张图
fn pack_ico(pngs: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len() as u32;
    for (n, png) in pngs {
        let d = if *n >= 256 { 0 } else { *n as u8 };
        out.extend_from_slice(&[d, d, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in pngs {
        out.extend_from_slice(png);
    }
    out
}
