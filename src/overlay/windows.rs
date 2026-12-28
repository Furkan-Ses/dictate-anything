use anyhow::Result;

use super::{Frame, Window};

pub struct Surface;

impl Window for Surface {
    fn open() -> Result<Self> {
        anyhow::bail!("not implemented")
    }

    fn scale(&self) -> f32 {
        1.0
    }

    fn present(&mut self, _frame: &Frame) -> Result<()> {
        Ok(())
    }

    fn hide(&mut self) {}
}
