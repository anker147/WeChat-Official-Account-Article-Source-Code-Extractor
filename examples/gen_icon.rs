//! 生成应用图标 assets/app.ico：微信绿圆角底 + 白色文稿横线。
//! 运行一次 `cargo run --example gen_icon` 即可重新生成。

use image::{ImageFormat, Rgba, RgbaImage};

fn in_rounded_rect(x: u32, y: u32, size: u32, radius: u32) -> bool {
    let r = radius as i64;
    let (px, py) = (x as i64, y as i64);
    // 四个圆角区域做圆内判定，其余直接在内
    let corners = [
        (r, r),                              // 左上
        (size as i64 - r, r),                // 右上
        (r, size as i64 - r),                // 左下
        (size as i64 - r, size as i64 - r),  // 右下
    ];
    let in_corner_zone = |cx: i64, cy: i64| -> bool {
        let (dx, dy) = (px - cx, py - cy);
        let (sx, sy) = (
            if cx < (size as i64) / 2 { px < cx } else { px >= cx },
            if cy < (size as i64) / 2 { py < cy } else { py >= cy },
        );
        sx && sy
    };
    for (cx, cy) in corners {
        let dx = px - cx;
        let dy = py - cy;
        if in_corner_zone(cx, cy) && dx * dx + dy * dy > r * r {
            return false;
        }
    }
    true
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let size = 256u32;
    let mut img = RgbaImage::new(size, size);
    let bg = Rgba([0x07u8, 0xC1, 0x60, 0xFF]); // 微信绿
    let white = Rgba([255u8, 255, 255, 255]);
    let radius = 52u32;

    for y in 0..size {
        for x in 0..size {
            if in_rounded_rect(x, y, size, radius) {
                img.put_pixel(x, y, bg);
            }
        }
    }

    // 白色"文稿横线"：三条，宽度递减，模拟文稿排版
    let bars: [(u32, u32, u32); 3] = [(64, 84, 128), (64, 122, 128), (64, 160, 84)];
    for (bx, by, bw) in bars {
        let bar_h = 16u32;
        let bar_r = 8u32;
        for y in by..by + bar_h {
            for x in bx..bx + bw {
                // 横条两端做圆角
                let in_left = x - bx >= bar_r || (y - by) as i64 - (bar_h as i64) / 2 == 0;
                let in_right = bx + bw - x > bar_r || (y - by) as i64 - (bar_h as i64) / 2 == 0;
                if in_left && in_right {
                    img.put_pixel(x, y, white);
                }
            }
        }
    }

    // 右下角一个小白色箭头（表示导出/迁移）
    let ax = 150u32;
    let ay = 196u32;
    for i in 0..40u32 {
        // 箭头斜杆
        let (x, y) = (ax + i / 2, ay + i);
        for dx in 0..10u32 {
            for dy in 0..10u32 {
                let px = x + dx;
                let py = y + dy - 4;
                if px < size && py < size {
                    img.put_pixel(px, py, white);
                }
            }
        }
    }
    // 箭头头部（三角形）
    for row in 0..26u32 {
        let width = 26 - row * 2;
        if width == 0 {
            break;
        }
        let y = ay + 24 + row;
        let x_start = ax + 60 - row + 8;
        for x in x_start..x_start + width {
            if x < size && y < size {
                img.put_pixel(x, y, white);
            }
        }
    }

    std::fs::create_dir_all("assets")?;
    let dyn_img = image::DynamicImage::ImageRgba8(img);
    dyn_img.save_with_format("assets/app.ico", ImageFormat::Ico)?;
    dyn_img.save_with_format("assets/app_256.png", ImageFormat::Png)?;
    println!("已生成 assets/app.ico 与 assets/app_256.png");
    Ok(())
}
