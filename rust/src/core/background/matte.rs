//! 只在轮廓附近估算混色比例，避免对整幅图做邻域搜索。
use std::collections::VecDeque;

use image::RgbaImage;

use super::{BackgroundModel, TOLERANCE_SPAN};

/// 用四对相反方向检查细线，同时在这八个方向寻找邻近的实心前景。
const AXES: [(i32, i32); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];

/// 底色的通道差过小时，色相对噪声过于敏感，只使用常规羽化。
const MIN_CHROMA: f32 = 50.0;
/// 低于该色差视为中性或 JPEG 底噪，阻止沿实心头发向内传播。
const MIN_TINT: i16 = 9;

/// 实心发色不可见时的中性深色参照，仅用于检查细线的混色方向与覆盖率。
const DARK_HAIR: [u8; 4] = [28, 28, 28, 255];

pub(super) struct Matte<'a> {
    pub image: &'a RgbaImage,
    pub diff: &'a [u8],
    pub model: &'a BackgroundModel,
    pub threshold: f32,
}

impl Matte<'_> {
    /// 比背景噪声还弱的起伏不作发丝恢复。调高判定阈值时也提高恢复门槛。
    pub(super) fn noise_floor(&self) -> f32 {
        (self.model.noise * 2.5).max(self.threshold * 0.25).max(4.0)
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let w = self.image.width();
        if (x as u32) < w && (y as u32) < self.image.height() {
            Some((y as u32 * w + x as u32) as usize)
        } else {
            None
        }
    }

    /// 只沿上下左右传播，避免通过斜角把独立的背景斑块连到衣服上。
    fn adjacent(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let w = self.image.width() as usize;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .into_iter()
            .filter_map(move |(dx, dy)| self.index(x + dx, y + dy))
    }

    /// 区分沿轮廓过渡的单像素混色与成片的近色衣料、发饰。
    /// 只保护与明确前景相连且相对底色有稳定差异的色块，避免把背景噪声也保留下来。
    pub(super) fn solid_regions(&self) -> Vec<bool> {
        let w = self.image.width() as usize;
        // 判定阈值仍可调。底色本身有起伏时，先排除正常的背景波动。
        let floor = (self.threshold * 0.4).max(self.model.noise * 3.0).max(8.0);
        // 衣服边缘的 JPEG 色差可能小于内部，仅作为传播候选，不能单独触发保护。
        let edge_floor = self.noise_floor();
        let upper = self.threshold + TOLERANCE_SPAN;
        let mut candidate = vec![false; self.diff.len()];
        let mut protected = vec![false; self.diff.len()];
        let mut queue = VecDeque::new();
        // 按 2×2 区域寻找稳定色块，容许 JPEG 压缩在高对比度接缝引入的色差。
        for y in 1..self.image.height() as usize {
            for x in 1..w {
                let i = y * w + x;
                let block = [i, i - 1, i - w, i - w - 1];
                if !block
                    .iter()
                    .all(|&j| (edge_floor..=upper).contains(&(self.diff[j] as f32)))
                {
                    continue;
                }
                // 按通道极差比较，避免接缝朝向不同导致同一衣领两边结果不一致。
                let pixels = block.map(|j| self.image.get_pixel((j % w) as u32, (j / w) as u32).0);
                if (0..3).all(|c| {
                    let values = pixels.map(|p| p[c]);
                    // 沿用软边的色阶跨度，超过跨度时不能把两个不同的物体连为一片。
                    let range =
                        values.into_iter().max().unwrap() - values.into_iter().min().unwrap();
                    range as f32 <= TOLERANCE_SPAN
                }) {
                    for j in block {
                        candidate[j] = true;
                    }
                }
            }
        }
        // 交叉发丝也可能形成 2×2 交点。种子必须贴着明确主体，且附近存在
        // 完整的 3×3 同色内部。仅对接缝做检查，不缓存整件衣服的像素坐标。
        let (hi, lo) = self.chroma_channels();
        // 原片中的几像素可能仅是 JPEG 混色带。把稳定内区的半径按长边
        // 折算到约 900px 的预览尺度，避免偶然的交点保护整圈相连的发梢。
        let scale = (self.image.width().max(self.image.height()) / 900).clamp(1, 8) as i32;
        let stable_core = |i: usize| {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            // 细发叠在彩底上也会形成小片近色区。混色方向与深色发丝一致时，
            // 必须看到更完整的稳定内区才判为饰物，避免把发丝间的原底色锁住。
            let p = self.image.get_pixel(x as u32, y as u32).0;
            let (a, error) = self.project(p, DARK_HAIR);
            let ambiguous = self.model.color[hi] - self.model.color[lo] >= MIN_CHROMA
                && a > 0.0
                && error < 18.0;
            // 混色区至少需要 5×5 支持，预览上的纯色小发夹仍可用 3×3 范围。
            let radius = if ambiguous && !self.uniform_square(x - 1, y - 1, p, 2, 3) {
                2
            } else {
                1
            };
            let radius = radius.max(scale);
            (-radius..=radius).all(|dy| {
                (-radius..=radius).all(|dx| {
                    self.index(x + dx, y + dy).is_some_and(|j| {
                        candidate[j]
                            && self.diff[j] as f32 >= floor
                            && self.diff[i].abs_diff(self.diff[j]) <= 8
                    })
                })
            })
        };
        for (i, &solid) in candidate.iter().enumerate() {
            if solid
                && self.adjacent(i).any(|j| self.diff[j] as f32 > upper)
                && self.adjacent(i).any(|j| {
                    // 跳过紧贴衣领的一个压缩噪点，但不要越过色块边界。
                    if !candidate[j] {
                        return false;
                    }
                    // 从接缝向色块内部移动，确保更大的采样窗不会跨回主体。
                    let dx = (j % w) as i32 - (i % w) as i32;
                    let dy = (j / w) as i32 - (i / w) as i32;
                    let x = (i % w) as i32 + dx * scale;
                    let y = (i / w) as i32 + dy * scale;
                    self.index(x, y)
                        .is_some_and(|k| stable_core(k) || self.adjacent(k).any(stable_core))
                })
            {
                protected[i] = true;
                queue.push_back(i);
            }
        }
        // 只沿连续色块传播保护，不能穿过细发丝或真实底色。
        while let Some(i) = queue.pop_front() {
            for j in self.adjacent(i) {
                if candidate[j] && !protected[j] {
                    protected[j] = true;
                    queue.push_back(j);
                }
            }
        }
        protected
    }

    /// 彩色底下的密集发丝会形成比羽化宽得多的混色区。沿底色色偏连续的像素
    /// 向内探索，遇到实色前景或受保护的发饰、衣物即停，不改变背景连通域。
    pub(super) fn extend_band(&self, band: &mut [bool], background: &[bool], protected: &[bool]) {
        let bg = self.model.color;
        let (hi, lo) = self.chroma_channels();
        if bg[hi] - bg[lo] < MIN_CHROMA {
            return;
        }
        let raw = self.image.as_raw();
        let mixed = |i: usize| {
            let tint = raw[i * 4 + hi] as i16 - raw[i * 4 + lo] as i16;
            raw[i * 4 + 3] == 255 && tint >= MIN_TINT && tint as f32 <= bg[hi] - bg[lo] + 10.0
        };
        let mut queue = VecDeque::new();
        for (i, &edge) in band.iter().enumerate() {
            if edge && mixed(i) {
                queue.push_back(i);
            }
        }
        // 根据分辨率限制搜索深度，预览和原图都覆盖同一比例的发梢。
        // 大图发尾可能超过 64 像素。扩散只访问一次，允许覆盖完整的混色区，
        // 单点搜索参照色仍限制在 64 像素以内。
        for _ in 0..self.reach() {
            if queue.is_empty() {
                break;
            }
            for _ in 0..queue.len() {
                let i = queue.pop_front().unwrap();
                for j in self.adjacent(i) {
                    if !band[j] && !background[j] && !protected[j] && mixed(j) {
                        band[j] = true;
                        queue.push_back(j);
                    }
                }
            }
        }
    }

    /// 上限约为长边的 2%，小图至少取 6 像素。
    fn reach(&self) -> i32 {
        (self.image.width().max(self.image.height()) / 45).clamp(6, 128) as i32
    }

    /// 取底色最强和最弱的通道，用色差排除单纯的亮度变化。
    pub(super) fn chroma_channels(&self) -> (usize, usize) {
        let bg = self.model.color;
        let (mut hi, mut lo) = (0, 0);
        for c in 1..3 {
            if bg[c] > bg[hi] {
                hi = c;
            }
            if bg[c] < bg[lo] {
                lo = c;
            }
        }
        (hi, lo)
    }

    /// 对仍带有底色色偏的边缘，沿多个方向找实心前景。校验观察色能否由
    /// 前景和原底色混合得到，避免仅凭颜色相近就去掉衣服或饰品。
    pub(super) fn recover_fringe(
        &self,
        i: usize,
        background: &[bool],
        alpha: f32,
    ) -> Option<(f32, [u8; 4])> {
        let bg = self.model.color;
        let (hi, lo) = self.chroma_channels();
        let span = bg[hi] - bg[lo];
        let w = self.image.width() as usize;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        let p = self.image.get_pixel(x as u32, y as u32).0;
        let tint = p[hi] as f32 - p[lo] as f32;
        if span < MIN_CHROMA
            || p[3] != 255
            || tint < MIN_TINT as f32
            || tint > span + 10.0
            || (tint - (1.0 - alpha) * span).abs() <= 8.0
        {
            return None;
        }
        // 深色发丝会叠加、交叉。以亮度估算发量，色度用于校验是否属于同一底色。
        let luma = |rgb: [f32; 3]| rgb[0] * 0.299 + rgb[1] * 0.587 + rgb[2] * 0.114;
        let brightness = |v: [u8; 4]| luma([v[0] as f32, v[1] as f32, v[2] as f32]);
        let spill = tint / span;
        let hair = (0..3)
            .all(|c| (p[c] as f32 - p[lo] as f32 - spill * (bg[c] - bg[lo])).abs() <= 22.0)
            && (brightness(p) - spill * luma(bg)) < 58.0;
        // 灰色衣袖的纹理也会带有弱色偏。没有透明度证据且各通道都比深色
        // 发丝亮时，不用更暗的邻居反推覆盖率，否则会在实心衣料上留下彩点。
        // 若附近有与背景反向的明确肤色，仍允许后面的三通道投影消除脸侧色边。
        let weak_tint = alpha == 1.0 && tint < span * 0.25 && p[lo] >= 38;
        if alpha == 1.0 && self.flat_patch(i, p, 5) {
            return None;
        }
        let mut best = None;
        let mut score = f32::MAX;
        for (dx, dy) in AXES {
            for sign in [-1, 1] {
                for r in 1..=self.reach().min(64) {
                    // 更远的参考色即便完全匹配，也不会优于当前候选。
                    if r as f32 * 0.3 >= score {
                        break;
                    }
                    let Some(j) = self.index(x + sign * dx * r, y + sign * dy * r) else {
                        break;
                    };
                    if background[j] {
                        break;
                    }
                    let q = self.image.get_pixel((j % w) as u32, (j / w) as u32).0;
                    if q[3] != 255 {
                        break;
                    }
                    let max = q[0].max(q[1]).max(q[2]);
                    if !weak_tint && hair && max <= 75 && max - q[0].min(q[1]).min(q[2]) <= 12 {
                        let contrast = luma(bg) - brightness(q);
                        if contrast > 55.0 {
                            let a = ((luma(bg) - brightness(p)) / contrast).clamp(0.0, 1.0);
                            if (a + spill - 1.0).abs() < 0.38 {
                                let cost = r as f32 + (a + spill - 1.0).abs() * 24.0;
                                if cost < score {
                                    best = Some((a, q));
                                    score = cost;
                                }
                            }
                        }
                        break;
                    }
                    // 肤色和灰色衣料都可作为参照。灰色仅校正明显的色偏，保留织物纹理。
                    let neutral =
                        !weak_tint && !hair && tint > 20.0 && max - q[0].min(q[1]).min(q[2]) <= 12;
                    if q[lo] as i16 - q[hi] as i16 > 18 || neutral {
                        let (a, error) = self.project(p, q);
                        let cost = error + r as f32 * 0.3;
                        if error < 20.0 && cost < score {
                            best = Some((a, q));
                            score = cost;
                        }
                        break;
                    }
                }
            }
        }
        // 稀疏飞发可能在所有方向上都只能采到底色。严格符合深色混色模型
        // 时复用细丝参照，保留它本身的深浅，不能直接置为目标色。
        if best.is_none() && hair && !weak_tint {
            // 高分辨率发尾间可能没有纯色参照，JPEG 还会把暗部通道截到零。
            // 亮度与色度都支持同一覆盖率时，沿用上面实心发丝的估算方式。
            let contrast = luma(bg) - brightness(DARK_HAIR);
            let a = ((luma(bg) - brightness(p)) / contrast.max(1.0)).clamp(0.0, 1.0);
            // 通道被截断后色度高估了底色比例，放宽这部分误差，仍按亮度保留发量。
            let clipped = p[lo] <= 5 && spill > 0.2;
            let tolerance = if clipped { 0.55 } else { 0.32 };
            if contrast > 55.0 && (a + spill - 1.0).abs() < tolerance && a < 0.95 {
                return Some((a, DARK_HAIR));
            }
            // 暗底的明度对比不够时，仍可用三通道投影校验。
            let (a, error) = self.project(p, DARK_HAIR);
            if error < 14.0 && a < 0.95 {
                return Some((a, DARK_HAIR));
            }
        }
        best
    }

    /// 在四个方向上检查是否有与当前像素同色的实心区域，包含色块的边角。
    fn flat_patch(&self, i: usize, p: [u8; 4], tolerance: u8) -> bool {
        let w = self.image.width() as usize;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        let side = (self.image.width().max(self.image.height()) / 900).clamp(3, 9) as i32;
        [x + 1 - side, x].into_iter().any(|left| {
            [y + 1 - side, y]
                .into_iter()
                .any(|top| self.uniform_square(left, top, p, tolerance, side))
        })
    }

    /// 用完整的方形色块作实色证据；越界部分不外推。
    fn uniform_square(&self, x: i32, y: i32, p: [u8; 4], tolerance: u8, side: i32) -> bool {
        (0..side).all(|dy| {
            (0..side).all(|dx| {
                self.index(x + dx, y + dy).is_some_and(|j| {
                    let q = &self.image.as_raw()[j * 4..j * 4 + 3];
                    (0..3).all(|c| p[c].abs_diff(q[c]) <= tolerance)
                })
            })
        })
    }

    /// 两侧都迅速回到底色，说明可能是没有实心内核的单根发丝。
    /// 要求两侧都属于连通背景，避免在眉毛、衣领等内部纹理上开孔。
    pub(super) fn thin_line(&self, i: usize, background: &[bool]) -> bool {
        let w = self.image.width() as usize;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        let limit = (self.diff[i] as f32 * 0.45).min(self.threshold);
        AXES.iter().any(|&(dx, dy)| {
            [-1, 1].iter().all(|&sign| {
                (1..=2).any(|r| {
                    self.index(x + sign * dx * r, y + sign * dy * r)
                        .is_some_and(|j| background[j] && self.diff[j] as f32 <= limit)
                })
            })
        })
    }

    /// 在 RGB 空间把观察色投影到「底色 → 实心前景色」的线段上。
    /// 返回投影比例和各通道的最大残差，残差大表示候选颜色不匹配。
    fn project(&self, pixel: [u8; 4], foreground: [u8; 4]) -> (f32, f32) {
        let mut observed = [0.0; 3];
        let mut axis = [0.0; 3];
        let (mut dot, mut norm) = (0.0, 0.0);
        for c in 0..3 {
            observed[c] = pixel[c] as f32 - self.model.color[c];
            axis[c] = foreground[c] as f32 - self.model.color[c];
            dot += observed[c] * axis[c];
            norm += axis[c] * axis[c];
        }
        let alpha = (dot / norm.max(1.0)).clamp(0.0, 1.0);
        let mut error = 0.0f32;
        for c in 0..3 {
            error = error.max((observed[c] - axis[c] * alpha).abs());
        }
        (alpha, error)
    }

    /// 只允许跨过与深色发丝混色相符、且仍能透出明显底色的像素。
    /// 纯黑实线、彩色衣物边缘或不透明发根仍是连通域屏障。
    pub(super) fn translucent_strand(&self, i: usize) -> bool {
        let w = self.image.width() as usize;
        let pixel = self.image.get_pixel((i % w) as u32, (i / w) as u32).0;
        let (a, error) = self.project(pixel, DARK_HAIR);
        a > 0.0 && a < 0.9 && error < 14.0
    }

    /// 优先采用色调一致、对比度高的邻近前景。无可靠参照时沿用固定色阶过渡。
    pub(super) fn coverage(&self, i: usize, thin: bool) -> f32 {
        let w = self.image.width() as usize;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        let pixel = self.image.get_pixel(x as u32, y as u32).0;
        let distance = self.diff[i] as f32;
        let mut alpha = ((distance - self.threshold) / TOLERANCE_SPAN).clamp(0.0, 1.0);
        // 小于 12 个色阶的对比度增量不值得重估，避免实色轮廓受内部纹理干扰。
        let min_contrast = (distance + 12.0).max(self.threshold + TOLERANCE_SPAN);
        if min_contrast > 255.0 {
            return alpha;
        }
        // 限制色偏，防止借用邻近肤色去消除黑发上的白边。
        let max_error = (distance * 0.14).clamp(4.0, 20.0);
        let mut best = 0.0;
        // 稀疏采样把搜索上限固定在 32 个像素，不随照片尺寸增长。
        for radius in [1, 2, 4, 8] {
            for (dx, dy) in AXES {
                for step in [-radius, radius] {
                    let Some(j) = self.index(x + dx * step, y + dy * step) else {
                        continue;
                    };
                    let contrast = self.diff[j] as f32;
                    if contrast < min_contrast || contrast <= best {
                        continue;
                    }
                    let sample = self.image.get_pixel((j % w) as u32, (j / w) as u32).0;
                    if sample[3] != 255 {
                        continue;
                    }
                    let (a, error) = self.project(pixel, sample);
                    let score = contrast - error * 3.0 - radius as f32;
                    if error <= max_error && score > best {
                        best = score;
                        alpha = a;
                    }
                }
            }
        }
        // 孤立细丝找不到发根时，仅对符合深色发丝混色规律的像素使用深灰参照。
        if thin && best < self.model.color.into_iter().fold(0.0, f32::max) * 0.75 {
            let (a, error) = self.project(pixel, DARK_HAIR);
            if error <= max_error && a > 0.0 {
                return a;
            }
        }
        alpha
    }
}

/// 仅融合透明度相近的邻居，避免均值滤波把一像素宽的发丝摊到两侧。
pub(super) fn smooth_alpha_band(alpha: &mut [f32], w: u32, h: u32) {
    let src = alpha.to_vec();
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let i = (y * w + x) as usize;
            if src[i] <= 0.0 || src[i] >= 1.0 {
                continue;
            }
            let (mut sum, mut weight) = (0.0, 0.0);
            for yy in y - 1..=y + 1 {
                for xx in x - 1..=x + 1 {
                    let a = src[(yy * w + xx) as usize];
                    // 透明度相差超过 10% 视作跨越轮廓；中心像素权重恒为 1。
                    let k = (1.0 - (a - src[i]).abs() * 10.0).max(0.0);
                    sum += k * a;
                    weight += k;
                }
            }
            alpha[i] = sum / weight;
        }
    }
}
