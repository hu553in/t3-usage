use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use t3_usage::{DemoScreenshots, SCREENSHOT_SCALE as SCALE};

const ARROW_HEIGHT: f64 = 10.0 * SCALE;

fn silhouette_path(x0: f64, y0: f64, width: f64, height: f64, arrow_x: f64) -> String {
    let x1 = x0 + width;
    let y1 = y0 + height;
    let cr = 16.0 * SCALE;
    let half_w = 15.0 * SCALE;
    let tip_r = 5.2;
    let tip_y = y0 - ARROW_HEIGHT;
    [
        format!("M {} {y0}", x0 + cr),
        format!("L {} {y0}", arrow_x - half_w),
        format!(
            "C {} {y0} {} {} {} {}",
            arrow_x - half_w * 0.45,
            arrow_x - tip_r * 2.1,
            tip_y + 6.0,
            arrow_x - tip_r,
            tip_y + 2.0,
        ),
        format!(
            "Q {arrow_x} {} {} {}",
            tip_y - 0.8,
            arrow_x + tip_r,
            tip_y + 2.0,
        ),
        format!(
            "C {} {} {} {y0} {} {y0}",
            arrow_x + tip_r * 2.1,
            tip_y + 6.0,
            arrow_x + half_w * 0.45,
            arrow_x + half_w,
        ),
        format!("L {} {y0}", x1 - cr),
        format!("A {cr} {cr} 0 0 1 {x1} {}", y0 + cr),
        format!("L {x1} {}", y1 - cr),
        format!("A {cr} {cr} 0 0 1 {} {y1}", x1 - cr),
        format!("L {} {y1}", x0 + cr),
        format!("A {cr} {cr} 0 0 1 {x0} {}", y1 - cr),
        format!("L {x0} {}", y0 + cr),
        format!("A {cr} {cr} 0 0 1 {} {y0}", x0 + cr),
        "Z".to_owned(),
    ]
    .join(" ")
}

struct RenderedSvg {
    svg: String,
    width: f64,
    height: f64,
}

fn build_svg(shots: DemoScreenshots) -> RenderedSvg {
    let pop = shots.popover;
    let bar = shots.menubar;
    let menu_bar_h = bar.height;
    let width = bar.width;
    let pop_x = ((width - pop.width) / 2.0).round();
    let pop_top = menu_bar_h + 4.0 * SCALE;
    let pop_y = pop_top + ARROW_HEIGHT;
    let height = pop_y + pop.height + 56.0 * SCALE;
    let shape_path = silhouette_path(pop_x, pop_y, pop.width, pop.height, width / 2.0);
    let frame_radius = 36;
    let pop_sheen_y2 = pop_y + 80.0;
    let pop_box_h = pop.height + ARROW_HEIGHT;
    let bar_sep_y = menu_bar_h - 1.0;
    let inner_w = width - 2.0;
    let inner_h = height - 2.0;
    let inner_radius = frame_radius - 1;

    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{width}" height="{height}" viewBox="0 0 {width} {height}" fill="none">
  <title>T3Usage macOS menu bar popover</title>
  <desc>T3Usage menu bar popover showing sample usage limits for Codex, Antigravity, and Claude.</desc>
  <defs>
    <clipPath id="frame-clip"><rect width="{width}" height="{height}" rx="{frame_radius}" /></clipPath>
    <clipPath id="menubar-clip"><rect width="{width}" height="{menu_bar_h}" /></clipPath>
    <clipPath id="popover-clip"><path d="{shape_path}" /></clipPath>
    <radialGradient id="glow-indigo" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="translate({:.1} {:.1}) scale({:.1} {:.1})">
      <stop offset="0" stop-color="#3d4a8f" stop-opacity="0.85" />
      <stop offset="1" stop-color="#3d4a8f" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="glow-plum" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="translate({:.1} {:.1}) scale({:.1} {:.1})">
      <stop offset="0" stop-color="#4f336b" stop-opacity="0.72" />
      <stop offset="1" stop-color="#4f336b" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="glow-teal" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="translate({:.1} {:.1}) scale({:.1} {:.1})">
      <stop offset="0" stop-color="#244061" stop-opacity="0.45" />
      <stop offset="1" stop-color="#244061" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="popover-sheen" x1="0" y1="{pop_top}" x2="0" y2="{pop_sheen_y2}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#ffffff" stop-opacity="0.055" />
      <stop offset="1" stop-color="#ffffff" stop-opacity="0" />
    </linearGradient>
    <filter id="glass-blur" x="-15%" y="-15%" width="130%" height="130%" color-interpolation-filters="sRGB">
      <feGaussianBlur stdDeviation="28" edgeMode="duplicate" />
    </filter>
    <filter id="popover-shadow" x="-30%" y="-30%" width="160%" height="180%" color-interpolation-filters="sRGB">
      <feDropShadow dx="0" dy="44" stdDeviation="36" flood-color="#000000" flood-opacity="0.48" />
      <feDropShadow dx="0" dy="14" stdDeviation="14" flood-color="#000000" flood-opacity="0.34" />
    </filter>
    <g id="backdrop">
      <rect width="{width}" height="{height}" fill="#161822" />
      <rect width="{width}" height="{height}" fill="url(#glow-indigo)" />
      <rect width="{width}" height="{height}" fill="url(#glow-plum)" />
      <rect width="{width}" height="{height}" fill="url(#glow-teal)" />
    </g>
  </defs>
  <g clip-path="url(#frame-clip)">
    <use xlink:href="#backdrop" />
    <g clip-path="url(#menubar-clip)">
      <use xlink:href="#backdrop" filter="url(#glass-blur)" />
      <rect width="{width}" height="{menu_bar_h}" fill="#1a1c29" fill-opacity="0.48" />
    </g>
    <rect y="{bar_sep_y}" width="{width}" height="1" fill="#ffffff" fill-opacity="0.09" />
    <image width="{bar_w}" height="{bar_h}" xlink:href="data:image/png;base64,{bar_b64}" />
    <path d="{shape_path}" fill="#1f2027" filter="url(#popover-shadow)" />
    <g clip-path="url(#popover-clip)">
      <use xlink:href="#backdrop" filter="url(#glass-blur)" />
      <rect x="{pop_x}" y="{pop_top}" width="{pop_w}" height="{pop_box_h}" fill="#22232a" fill-opacity="0.8" />
      <rect x="{pop_x}" y="{pop_top}" width="{pop_w}" height="{pop_box_h}" fill="url(#popover-sheen)" />
      <image x="{pop_x}" y="{pop_y}" width="{pop_w}" height="{pop_h}" xlink:href="data:image/png;base64,{pop_b64}" />
    </g>
    <path d="{shape_path}" stroke="#000000" stroke-opacity="0.35" stroke-width="3" />
    <path d="{shape_path}" stroke="#c7d1f5" stroke-opacity="0.18" stroke-width="2" />
  </g>
  <rect x="1" y="1" width="{inner_w}" height="{inner_h}" rx="{inner_radius}" stroke="#a8b4e6" stroke-opacity="0.14" stroke-width="2" />
</svg>
"##,
        width * 0.14,
        height * 0.06,
        width * 0.7,
        height * 0.72,
        width * 0.92,
        height * 0.94,
        width * 0.68,
        height * 0.68,
        width * 0.82,
        height * 0.15,
        width * 0.45,
        height * 0.45,
        bar_w = bar.width,
        bar_h = bar.height,
        bar_b64 = bar.base64,
        pop_w = pop.width,
        pop_h = pop.height,
        pop_b64 = pop.base64,
    );

    RenderedSvg { svg, width, height }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let shots = t3_usage::render_demo_screenshots(Path::new("AppIcon.icns"))?;
    let RenderedSvg { svg, width, height } = build_svg(shots);
    let directory = Path::new("assets/screenshots");
    let output = directory.join("popover.svg");
    match fs::read(&output) {
        Ok(existing) if existing == svg.as_bytes() => {
            println!("{} is unchanged ({width}x{height}).", output.display());
            return Ok(());
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }

    fs::create_dir_all(directory)?;
    let mut staged = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o644))
        .tempfile_in(directory)?;
    staged.write_all(svg.as_bytes())?;
    staged.persist(&output)?;
    println!(
        "Updated {} ({width}x{height}, 1x {}pt).",
        output.display(),
        width / SCALE,
    );
    Ok(())
}
