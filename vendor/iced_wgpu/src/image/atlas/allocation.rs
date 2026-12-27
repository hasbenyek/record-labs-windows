use crate::core::Size;
use crate::image::atlas::allocator;

#[derive(Debug)]
pub enum Allocation {
    Partial {
        layer: usize,
        region: allocator::Region,
        atlas_size: u32,
    },
    Full {
        layer: usize,
        size: u32,
    },
    Standalone {
        width: u32,
        height: u32,
    },
}

impl Allocation {
    pub fn position(&self) -> (u32, u32) {
        match self {
            Allocation::Partial { region, .. } => region.position(),
            Allocation::Full { .. } | Allocation::Standalone { .. } => (0, 0),
        }
    }

    pub fn size(&self) -> Size<u32> {
        match self {
            Allocation::Partial { region, .. } => region.size(),
            Allocation::Full { size, .. } => Size::new(*size, *size),
            Allocation::Standalone { width, height } => {
                Size::new(*width, *height)
            }
        }
    }

    pub fn padding(&self) -> Size<u32> {
        match self {
            Allocation::Partial { region, .. } => region.padding(),
            Allocation::Full { .. } | Allocation::Standalone { .. } => {
                Size::new(0, 0)
            }
        }
    }

    pub fn layer(&self) -> usize {
        match self {
            Allocation::Partial { layer, .. } => *layer,
            Allocation::Full { layer, .. } => *layer,
            Allocation::Standalone { .. } => 0,
        }
    }

    pub fn atlas_size(&self) -> u32 {
        match self {
            Allocation::Partial { atlas_size, .. } => *atlas_size,
            Allocation::Full { size, .. } => *size,
            Allocation::Standalone { width, height } => {
                (*width).max(*height).max(1)
            }
        }
    }
}
