//! 只在轮廓附近估算混色比例，避免对整幅图做邻域搜索。
use std::collections::VecDeque;

use image::RgbaImage;

use super::{BackgroundModel, TOLERANCE_SPAN};

/// 用四对相反方向检查细线，同时在这八个方向寻找邻近的实心前景。
const AXES: [(i32, i32); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];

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
        let stable_core = |i: usize| {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            (-1..=1).all(|dy| {
                (-1..=1).all(|dx| {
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
                    candidate[j] && (stable_core(j) || self.adjacent(j).any(stable_core))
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

    /// JPEG 色度扩散或缩小重采样会让蓝边的亮度和色度不再符合同一个混合比例。
    /// 只有底色、深色头发和过渡像素三者相邻时，才用亮度估算覆盖率并借用发色。
    pub(super) fn hair_fringe(
        &self,
        i: usize,
        background: &[bool],
        alpha: f32,
    ) -> Option<(f32, [u8; 4])> {
        let bg = self.model.color;
        let w = self.image.width() as usize;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        let p = self.image.get_pixel(x as u32, y as u32).0;
        // 先检查色偏是否沿原底色方向。无彩色底、近似实色和色相明显不同的像素跳过。
        let mut hi = 0;
        let mut lo = 0;
        for c in 1..3 {
            if bg[c] > bg[hi] {
                hi = c;
            }
            if bg[c] < bg[lo] {
                lo = c;
            }
        }
        let span = bg[hi] - bg[lo];
        if span < 50.0 || p[3] != 255 {
            return None;
        }
        // 正常反解后底色方向的通道差很小，保留原有混色和发色细节。
        let tint = p[hi] as f32 - p[lo] as f32;
        if (tint - (1.0 - alpha) * span).abs() <= 10.0 {
            return None;
        }
        let spill = tint / span;
        if !(0.06..1.03).contains(&spill) {
            return None;
        }
        for c in 0..3 {
            let residual = p[c] as f32 - p[lo] as f32 - spill * (bg[c] - bg[lo]);
            if residual.abs() > 18.0 {
                return None;
            }
        }
        // 沿轮廓法向的两端分别找连通底色和低饱和深色实心发根。
        // 避免把孤立于头发内部的蓝色发饰当作残边。
        let luma = |rgb: [f32; 3]| rgb[0] * 0.299 + rgb[1] * 0.587 + rgb[2] * 0.114;
        let brightness = |v: [u8; 4]| luma([v[0] as f32, v[1] as f32, v[2] as f32]);
        for (dx, dy) in AXES {
            for sign in [-1, 1] {
                let (dx, dy) = (sign * dx, sign * dy);
                if !(1..=2).any(|r| {
                    self.index(x + dx * r, y + dy * r)
                        .is_some_and(|j| background[j])
                }) {
                    continue;
                }
                for r in 1..=3 {
                    let Some(j) = self.index(x - dx * r, y - dy * r) else {
                        break;
                    };
                    let q = self.image.get_pixel((j % w) as u32, (j / w) as u32).0;
                    let max = q[0].max(q[1]).max(q[2]);
                    if background[j]
                        || q[3] != 255
                        || max > 75
                        || max - q[0].min(q[1]).min(q[2]) > 12
                    {
                        continue;
                    }
                    let contrast = luma(bg) - brightness(q);
                    if contrast < 55.0 {
                        continue;
                    }
                    let a = (luma(bg) - brightness(p)) / contrast;
                    // 色度与亮度都必须支持局部混色，不能仅因像素偏蓝就去色。
                    if (0.05..=1.1).contains(&a) && (a + spill - 1.0).abs() < 0.38 {
                        return Some((a.min(1.0), q));
                    }
                }
            }
        }
        None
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
