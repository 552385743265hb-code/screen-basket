//! 绘图基础：Direct2D / DirectWrite / WIC 工厂、分层窗口画布、PNG 读写

use std::path::Path;

use windows::core::*;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::*;

/// 界面字体（中文会自动回退到微软雅黑）
pub const UI_FONT: &str = "Segoe UI Variable Text";

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    /// 圆头圆角的线型
    pub round: ID2D1StrokeStyle,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let round = d2d.CreateStrokeStyle(&props, None)?;
            Ok(Self { d2d, dw, wic, round })
        }
    }

    pub fn font(&self, family: &str, size: f32, weight: DWRITE_FONT_WEIGHT) -> Result<IDWriteTextFormat> {
        unsafe {
            self.dw.CreateTextFormat(
                &HSTRING::from(family),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-cn"),
            )
        }
    }

    /// 排版一段文字，返回 (布局, 宽, 高)
    pub fn layout(&self, text: &[u16], fmt: &IDWriteTextFormat, max_w: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        unsafe {
            let l = self.dw.CreateTextLayout(text, fmt, max_w, 10000.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok((l, m.widthIncludingTrailingWhitespace, m.height))
        }
    }

    pub fn path(&self, build: impl FnOnce(&ID2D1GeometrySink)) -> Result<ID2D1PathGeometry> {
        unsafe {
            let geo = self.d2d.CreatePathGeometry()?;
            let sink = geo.Open()?;
            build(&sink);
            sink.Close()?;
            Ok(geo)
        }
    }

    /// 把 PBGRA 像素包成 WIC 位图
    pub fn wic_bitmap(&self, w: u32, h: u32, px: &[u8]) -> Result<IWICBitmap> {
        unsafe { self.wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, w * 4, px) }
    }

    /// 存成 24 位 PNG
    pub fn save_png(&self, src: &IWICBitmapSource, path: &Path) -> Result<()> {
        unsafe {
            let stream = self.wic.CreateStream()?;
            stream.InitializeFromFilename(&HSTRING::from(path.to_string_lossy().as_ref()), GENERIC_WRITE.0)?;
            let enc = self.wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame: Option<IWICBitmapFrameEncode> = None;
            let mut bag = None;
            enc.CreateNewFrame(&mut frame, &mut bag)?;
            let frame = frame.ok_or_else(|| Error::from(E_FAIL))?;
            frame.Initialize(None)?;
            let (mut w, mut h) = (0u32, 0u32);
            src.GetSize(&mut w, &mut h)?;
            frame.SetSize(w, h)?;
            let mut fmt = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut fmt)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(src, &fmt, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            frame.WriteSource(&conv, std::ptr::null())?;
            frame.Commit()?;
            enc.Commit()?;
            Ok(())
        }
    }

    /// 高质量缩放，输出 PBGRA 像素
    pub fn scaled(&self, src: &IWICBitmapSource, w: u32, h: u32) -> Result<Vec<u8>> {
        unsafe {
            let sc = self.wic.CreateBitmapScaler()?;
            sc.Initialize(src, w, h, WICBitmapInterpolationModeHighQualityCubic)?;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            sc.CopyPixels(std::ptr::null(), w * 4, &mut buf)?;
            Ok(buf)
        }
    }

    /// 读取图片文件，返回 (PBGRA 像素, 宽, 高)
    pub fn load(&self, path: &Path) -> Result<(Vec<u8>, u32, u32)> {
        unsafe {
            let dec = self.wic.CreateDecoderFromFilename(
                &HSTRING::from(path.to_string_lossy().as_ref()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = dec.GetFrame(0)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut w, mut h) = (0u32, 0u32);
            conv.GetSize(&mut w, &mut h)?;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            conv.CopyPixels(std::ptr::null(), w * 4, &mut buf)?;
            Ok((buf, w, h))
        }
    }
}

pub fn rt_props(kind: D2D1_RENDER_TARGET_TYPE, alpha: D2D1_ALPHA_MODE) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: kind,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    }
}

/// 从 PBGRA 内存创建 D2D 位图
pub fn bitmap(rt: &ID2D1RenderTarget, w: u32, h: u32, data: *const u8, stride: u32) -> Result<ID2D1Bitmap> {
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        rt.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(data as *const _), stride, &props)
    }
}

/// 把图片以"铺满裁切"的方式画进圆角矩形
pub unsafe fn draw_image(rt: &ID2D1RenderTarget, bmp: &ID2D1Bitmap, iw: f32, ih: f32, dst: Rect, radius: f32, alpha: f32) {
    if iw <= 0.0 || ih <= 0.0 || dst.w <= 0.0 || dst.h <= 0.0 {
        return;
    }
    let k = (dst.w / iw).max(dst.h / ih);
    let ox = dst.x + (dst.w - iw * k) * 0.5;
    let oy = dst.y + (dst.h - ih * k) * 0.5;
    let bprops = D2D1_BITMAP_BRUSH_PROPERTIES {
        extendModeX: D2D1_EXTEND_MODE_CLAMP,
        extendModeY: D2D1_EXTEND_MODE_CLAMP,
        interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    };
    let props = D2D1_BRUSH_PROPERTIES {
        opacity: alpha,
        transform: Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: ox, M32: oy },
    };
    if let Ok(br) = rt.CreateBitmapBrush(bmp, Some(&bprops), Some(&props)) {
        rt.FillRoundedRectangle(&dst.rr(radius), &br);
    }
}

/// 柔和投影：一圈圈逐渐变淡的圆角矩形叠出来
pub unsafe fn shadow(rt: &ID2D1RenderTarget, br: &ID2D1SolidColorBrush, r: Rect, radius: f32, alpha: f32, s: f32) {
    for i in 0..8 {
        let d = (i as f32 + 1.0) * 1.6 * s;
        br.SetColor(&rgba(0, 0.02 * alpha));
        rt.FillRoundedRectangle(&r.inflate(d).offset(0.0, 3.0 * s).rr(radius + d), br);
    }
}

/// 分层窗口的画布：DIB + D2D DC 渲染目标，画完用 UpdateLayeredWindow 贴到屏幕上
pub struct Layered {
    pub rt: ID2D1DCRenderTarget,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    cap_w: i32,
    cap_h: i32,
}

impl Layered {
    pub fn new(g: &Gfx) -> Result<Self> {
        unsafe {
            let rt = g
                .d2d
                .CreateDCRenderTarget(&rt_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ALPHA_MODE_PREMULTIPLIED))?;
            let dc = CreateCompatibleDC(None);
            Ok(Self { rt, dc, bmp: HBITMAP::default(), old: HGDIOBJ::default(), cap_w: 0, cap_h: 0 })
        }
    }

    fn free_bitmap(&mut self) {
        unsafe {
            if !self.bmp.is_invalid() {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bmp);
                self.bmp = HBITMAP::default();
                self.cap_w = 0;
                self.cap_h = 0;
            }
        }
    }

    fn ensure(&mut self, w: i32, h: i32) -> Result<()> {
        if !self.bmp.is_invalid() && w <= self.cap_w && h <= self.cap_h {
            return Ok(());
        }
        let (nw, nh) = (w.max(self.cap_w).max(1), h.max(self.cap_h).max(1));
        self.free_bitmap();
        unsafe {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: nw,
                    biHeight: -nh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(self.dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            self.old = SelectObject(self.dc, bmp);
            self.bmp = bmp;
            self.cap_w = nw;
            self.cap_h = nh;
        }
        Ok(())
    }

    /// 开始一帧：绑定画布、清成全透明
    pub fn begin(&mut self, w: i32, h: i32) -> Result<()> {
        self.ensure(w, h)?;
        unsafe {
            let rc = RECT { left: 0, top: 0, right: w, bottom: h };
            self.rt.BindDC(self.dc, &rc)?;
            self.rt.BeginDraw();
            self.rt.SetTransform(&identity());
            self.rt.Clear(Some(&rgba(0, 0.0)));
        }
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        unsafe { self.rt.EndDraw(None, None) }
    }

    /// 结束一帧并贴到窗口（屏幕坐标 x, y）
    pub fn present(&mut self, hwnd: HWND, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        self.end()?;
        unsafe {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                self.dc,
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Layered {
    fn drop(&mut self) {
        self.free_bitmap();
        unsafe {
            let _ = DeleteDC(self.dc);
        }
    }
}
