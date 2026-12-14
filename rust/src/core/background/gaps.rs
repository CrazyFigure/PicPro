//! 手臂与躯干之间可能留有封闭的背景。仅在彩底下寻找两端收窄、
//! 两侧都是深色衣料的小缝隙，不把普通的封闭同色块视作背景。
use super::matte::Matte;
use std::collections::VecDeque;

impl Matte<'_> {
    pub(super) fn include_sleeve_gaps(&self, mask: &mut [bool], protected: &[bool]) {
        let (hi, lo) = self.chroma_channels();
        let bg = self.model.color;
        let span = bg[hi] - bg[lo];
        // 白底不能提供可靠的色相证据，优先保留白衬衫。
        if span < 80.0 {
            return;
        }
        let mid = 3 - hi - lo;
        let hue = (bg[mid] - bg[lo]) / span;
        let (w, h) = (self.image.width() as usize, self.image.height() as usize);
        let raw = self.image.as_raw();
        let px = |i: usize| &raw[4 * i..4 * i + 4];
        // 修图或反光可把缝内底色提亮到通道饱和，比较通道相对位置，容许高光偏色。
        let matches = |i: usize| {
            let p = px(i);
            let tint = p[hi] as f32 - p[lo] as f32;
            p[3] == 255
                && p[hi] as f32 >= bg[hi] - 12.0
                && tint >= span * 0.4
                && (p[mid] as f32 - p[lo] as f32 - hue * tint).abs() <= tint * 0.30
        };
        // 仅遍历下部衣袖可能出现的位置，限制暂存空间，防止在大块彩色衣料上堆积坐标。
        let start = h * 2 / 3;
        let mut seen = vec![false; (h - start) * w];
        let mut queue = VecDeque::new();
        let mut region = Vec::new();
        let margin = (w / 300).clamp(2, 24);
        for seed in start * w..h * w {
            if mask[seed] || protected[seed] || seen[seed - start * w] || !matches(seed) {
                continue;
            }
            region.clear();
            queue.push_back(seed);
            seen[seed - start * w] = true;
            let (mut left, mut right, mut bottom) = (seed % w, seed % w, seed / w);
            let top = bottom;
            let mut closed = true;
            while let Some(i) = queue.pop_front() {
                let (x, y) = (i % w, i / w);
                left = left.min(x);
                right = right.max(x);
                bottom = bottom.max(y);
                // 超出缝隙尺寸就只标记访问状态，不再为整件衣服保存坐标。
                if right - left + 1 > w / 12 || bottom - top + 1 > h / 5 {
                    closed = false;
                }
                if closed {
                    region.push(i);
                }
                if x <= margin || x + margin >= w || y == start || y + 1 == h {
                    closed = false;
                    continue;
                }
                for j in [i - 1, i + 1, i - w, i + w] {
                    if mask[j] || protected[j] {
                        closed = false;
                    } else if !seen[j - start * w] && matches(j) {
                        seen[j - start * w] = true;
                        queue.push_back(j);
                    }
                }
            }
            let (width, height) = (right - left + 1, bottom - top + 1);
            // 排除大块、横向装饰、矩形布料与零碎压缩噪点。
            if !closed
                || width < 4
                || height < width * 2
                || !(0.28..=0.72).contains(&(region.len() as f32 / (width * height) as f32))
            {
                continue;
            }
            // 缝隙两端应收尖，中间两侧必须落在衣料上，并能看到底色在边缘的混色。
            let mut rows = vec![(w, 0); height];
            for &i in &region {
                let (first, last) = &mut rows[i / w - top];
                *first = (*first).min(i % w);
                *last = (*last).max(i % w);
            }
            let mut ends = [0, 0];
            let mut spill = 0;
            for (dy, (first, last)) in rows.into_iter().enumerate() {
                let y = top + dy;
                let row = y * w;
                if y < top + height / 5 {
                    ends[0] += last - first + 1;
                }
                if y > bottom - height / 5 {
                    ends[1] += last - first + 1;
                }
                for (edge, outer) in [
                    (row + first - 1, row + first - margin),
                    (row + last + 1, row + last + margin),
                ] {
                    if mask[outer] || px(outer)[hi] > 145 {
                        closed = false;
                    }
                    let p = px(edge);
                    if p[hi].saturating_sub(p[lo]) > 40 {
                        spill += 1;
                    }
                }
            }
            if closed && spill >= height && ends.iter().all(|&n| n * 2 < width * (height / 5)) {
                for &i in &region {
                    mask[i] = true;
                }
            }
        }
    }
}
