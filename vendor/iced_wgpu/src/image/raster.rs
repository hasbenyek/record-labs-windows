use crate::core::Size;
use crate::core::image;
use crate::graphics;
use crate::image::atlas::{self, Atlas};

use rustc_hash::FxHashMap;
use std::sync::{Arc, Weak};

pub type Image = graphics::image::Buffer;

/// Entry in cache corresponding to an image handle
#[derive(Debug)]
pub enum Memory {
    /// Image data on host
    Host(Image),
    /// Storage entry
    Device {
        entry: atlas::Entry,
        bind_group: Option<Arc<wgpu::BindGroup>>,
        allocation: Option<Weak<image::Memory>>,
    },
    Error(image::Error),
}

impl Memory {
    pub fn load(handle: &image::Handle) -> Self {
        match graphics::image::load(handle) {
            Ok(image) => Self::Host(image),
            Err(error) => Self::Error(error),
        }
    }

    pub fn dimensions(&self) -> Size<u32> {
        match self {
            Memory::Host(image) => {
                let (width, height) = image.dimensions();

                Size::new(width, height)
            }
            Memory::Device { entry, .. } => entry.size(),
            Memory::Error(_) => Size::new(1, 1),
        }
    }

    pub fn host(&self) -> Option<Image> {
        match self {
            Memory::Host(image) => Some(image.clone()),
            Memory::Device { .. } | Memory::Error(_) => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Cache {
    map: FxHashMap<image::Id, Memory>,
    last_hit: FxHashMap<image::Id, u64>,
    frame: u64,
    should_trim: bool,
}

impl Cache {
    pub fn get_mut(&mut self, handle: &image::Handle) -> Option<&mut Memory> {
        let _ = self.last_hit.insert(handle.id(), self.frame);

        self.map.get_mut(&handle.id())
    }

    pub fn insert(&mut self, handle: &image::Handle, memory: Memory) {
        let _ = self.map.insert(handle.id(), memory);
        let _ = self.last_hit.insert(handle.id(), self.frame);

        self.should_trim = true;
    }

    pub fn contains(&self, handle: &image::Handle) -> bool {
        self.map.contains_key(&handle.id())
    }

    pub fn has_standalone(&self) -> bool {
        self.map.values().any(|memory| {
            matches!(
                memory,
                Memory::Device {
                    entry: atlas::Entry::Contiguous(
                        atlas::Allocation::Standalone { .. }
                    ),
                    ..
                }
            )
        })
    }

    pub fn trim(
        &mut self,
        atlas: &mut Atlas,
        on_drop: impl Fn(Arc<wgpu::BindGroup>),
    ) {
        const ATLAS_GRACE_FRAMES: u64 = 120;
        const STANDALONE_GRACE_FRAMES: u64 = 2;

        let has_standalone = self.has_standalone();
        if !self.should_trim
            && !has_standalone
            && !(self.frame.is_multiple_of(60) && !self.map.is_empty())
        {
            self.frame = self.frame.wrapping_add(1);
            return;
        }

        let frame = self.frame;
        let last_hit = &mut self.last_hit;

        self.map.retain(|id, memory| {
            // Retain active allocations
            if let Memory::Device { allocation, .. } = memory
                && allocation
                    .as_ref()
                    .is_some_and(|allocation| allocation.strong_count() > 0)
            {
                let _ = last_hit.insert(*id, frame);
                return true;
            }

            let age = frame.saturating_sub(last_hit.get(id).copied().unwrap_or(0));
            let is_standalone = matches!(
                memory,
                Memory::Device {
                    entry: atlas::Entry::Contiguous(
                        atlas::Allocation::Standalone { .. }
                    ),
                    ..
                }
            );
            let grace = if is_standalone {
                STANDALONE_GRACE_FRAMES
            } else {
                ATLAS_GRACE_FRAMES
            };
            let retain = age <= grace;

            if !retain {
                let _ = last_hit.remove(id);
                log::debug!("Dropping image allocation: {id:?}");

                if let Memory::Device {
                    entry, bind_group, ..
                } = memory
                {
                    if let Some(bind_group) = bind_group.take() {
                        if !is_standalone {
                            on_drop(bind_group);
                        }
                    } else {
                        atlas.remove(entry);
                    }
                }
            }

            retain
        });

        self.should_trim = false;
        self.frame = self.frame.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_allocation_reports_dimensions_and_tracks_presence() {
        let alloc = atlas::Allocation::Standalone {
            width: 1280,
            height: 638,
        };
        assert_eq!(alloc.position(), (0, 0));
        assert_eq!(alloc.size(), Size::new(1280, 638));
        assert_eq!(alloc.padding(), Size::new(0, 0));
        assert_eq!(alloc.layer(), 0);
        assert_eq!(alloc.atlas_size(), 1280);

        let mut cache = Cache::default();
        assert!(!cache.has_standalone());
        let handle = image::Handle::from_rgba(2, 2, vec![255; 16]);
        cache.insert(
            &handle,
            Memory::Device {
                entry: atlas::Entry::Contiguous(alloc),
                bind_group: None,
                allocation: None,
            },
        );
        assert!(cache.has_standalone());
    }

    #[test]
    fn atlas_entries_survive_scroll_grace_while_standalone_evicts_fast() {
        fn block_on<F: std::future::Future>(fut: F) -> F::Output {
            use std::task::{Context, Poll, Waker};
            let waker = Waker::noop();
            let mut cx = Context::from_waker(waker);
            let mut fut = std::pin::pin!(fut);
            loop {
                if let Poll::Ready(val) = fut.as_mut().poll(&mut cx) {
                    return val;
                }
                std::thread::yield_now();
            }
        }

        let instance = wgpu::Instance::default();
        let adapter = match block_on(
            instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
        ) {
            Ok(a) => a,
            Err(_) => return,
        };
        let (device, _queue) = match block_on(
            adapter.request_device(&wgpu::DeviceDescriptor::default()),
        ) {
            Ok(dq) => dq,
            Err(_) => return,
        };
        let layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("test"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float {
                            filterable: true,
                        },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                }],
            });
        let mut atlas =
            Atlas::new(&device, adapter.get_info().backend, layout);
        let mut cache = Cache::default();

        let thumb = image::Handle::from_rgba(2, 2, vec![128; 16]);
        cache.insert(
            &thumb,
            Memory::Device {
                entry: atlas::Entry::Contiguous(atlas::Allocation::Full {
                    size: 16,
                    layer: 0,
                }),
                bind_group: None,
                allocation: None,
            },
        );
        let live = image::Handle::from_rgba(2, 2, vec![200; 16]);
        cache.insert(
            &live,
            Memory::Device {
                entry: atlas::Entry::Contiguous(atlas::Allocation::Standalone {
                    width: 2,
                    height: 2,
                }),
                bind_group: None,
                allocation: None,
            },
        );

        // Keep touching `live` for 60 frames while `thumb` is culled off-screen
        for _ in 0..60 {
            let _ = cache.get_mut(&live);
            cache.trim(&mut atlas, |_| {});
        }
        assert!(cache.contains(&thumb), "atlas thumbnail must survive 60 frames");
        assert!(cache.contains(&live), "active standalone must remain");

        // Stop touching `live`; after 3 frames `live` must evict while `thumb` stays
        for _ in 0..4 {
            cache.trim(&mut atlas, |_| {});
        }
        assert!(!cache.contains(&live), "stale standalone must evict quickly");
        assert!(cache.contains(&thumb), "atlas thumbnail still inside 120-frame grace");

        // Advance past 120 unhit frames (and the next periodic 60-frame sweep) -> `thumb` finally evicts
        for _ in 0..120 {
            cache.trim(&mut atlas, |_| {});
        }
        assert!(
            !cache.contains(&thumb),
            "unhit atlas thumbnail must evict after grace"
        );
    }
}
