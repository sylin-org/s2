use super::*;
use crate::display::{resize_rgb_aspect, rgb_to_gray};
use s2_spec::DisplayColorMode;
use std::sync::Arc;

pub struct ScalePass {
    pub width: Option<u32>,
    pub mode: DisplayColorMode,
}
impl MediaPass<VideoPacket> for ScalePass {
    type Output = VideoPacket;
    fn process(&mut self, mut p: VideoPacket) -> Result<VideoPacket, S2Error> {
        if self.width == Some(0)
            || p.width == 0
            || p.height == 0
            || u64::from(p.width) * u64::from(p.height) != (p.rgb.len() / 3) as u64
            || !p.rgb.len().is_multiple_of(3)
        {
            return Err(invalid("expected packed RGB24 with nonzero dimensions"));
        }
        if let Some(w) = self.width
            && w < p.width
        {
            let (w, h, rgb) = resize_rgb_aspect(&p.rgb, p.width, p.height, w);
            p.width = w;
            p.height = h;
            p.rgb = rgb.into();
        }
        if self.mode == DisplayColorMode::Gray {
            let gray = rgb_to_gray(&p.rgb);
            for (px, v) in Arc::make_mut(&mut p.rgb)
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(gray)
            {
                px.fill(v)
            }
        }
        Ok(p)
    }
}
