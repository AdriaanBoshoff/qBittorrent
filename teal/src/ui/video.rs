//! Draws a film's pictures on the graphics card.

use eframe::{
    egui::{PaintCallback, PaintCallbackInfo, Rect},
    egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor},
    wgpu::{self, *},
};
use std::sync::Arc;
use teal_player::Frame;

/// Draws `frame` over the whole of `rect`.
pub fn paint(rect: Rect, frame: Arc<Frame>, target: TextureFormat) -> PaintCallback {
    Callback::new_paint_callback(rect, Picture { frame, target })
}

struct Picture {
    frame: Arc<Frame>,
    target: TextureFormat,
}

/// Kept between pictures.
struct Screen {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    sampler: Sampler,
    planes: Option<Planes>,
}

struct Planes {
    size: (u32, u32),
    textures: [Texture; 3],
    group: BindGroup,
    /// Which picture was copied last.
    shown: (usize, u64),
}

impl Screen {
    fn new(device: &Device, target: TextureFormat) -> Self {
        let shader = device.create_shader_module(include_wgsl!("video.wgsl"));
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let plane = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("film"),
            entries: &[
                entry(0, plane),
                entry(1, plane),
                entry(2, plane),
                entry(3, BindingType::Sampler(SamplerBindingType::Filtering)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("film"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("film"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("corner"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some(if target.is_srgb() { "linear" } else { "plain" }),
                targets: &[Some(target.into())],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            layout,
            sampler,
            planes: None,
        }
    }

    fn planes(&self, device: &Device, size: (u32, u32)) -> Planes {
        let textures = [1, 2, 2].map(|half| {
            device.create_texture(&TextureDescriptor {
                label: Some("film"),
                size: extent(size.0 / half, size.1 / half),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            })
        });
        let views = textures
            .each_ref()
            .map(|t| t.create_view(&Default::default()));
        let entry = |binding, resource| BindGroupEntry { binding, resource };
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("film"),
            layout: &self.layout,
            entries: &[
                entry(0, BindingResource::TextureView(&views[0])),
                entry(1, BindingResource::TextureView(&views[1])),
                entry(2, BindingResource::TextureView(&views[2])),
                entry(3, BindingResource::Sampler(&self.sampler)),
            ],
        });
        Planes {
            size,
            textures,
            group,
            shown: (0, 0),
        }
    }
}

fn extent(width: u32, height: u32) -> Extent3d {
    Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

impl CallbackTrait for Picture {
    fn prepare(
        &self,
        device: &Device,
        queue: &Queue,
        _: &ScreenDescriptor,
        _: &mut CommandEncoder,
        kept: &mut CallbackResources,
    ) -> Vec<CommandBuffer> {
        let screen = kept
            .entry::<Screen>()
            .or_insert_with(|| Screen::new(device, self.target));
        let f = &self.frame;
        let size = (f.width, f.height);
        if size.0.max(size.1) > device.limits().max_texture_dimension_2d {
            screen.planes = None;
            return Vec::new();
        }
        if screen.planes.as_ref().is_none_or(|p| p.size != size) {
            screen.planes = Some(screen.planes(device, size));
        }
        let id = (Arc::as_ptr(f) as usize, f.number);
        if let Some(planes) = screen.planes.as_mut().filter(|p| p.shown != id) {
            planes.shown = id;
            let mut at = 0;
            for (texture, half) in planes.textures.iter().zip([1, 2, 2]) {
                let (w, h) = (size.0 / half, size.1 / half);
                let len = (w * h) as usize;
                queue.write_texture(
                    texture.as_image_copy(),
                    &f.data[at..at + len],
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w),
                        rows_per_image: None,
                    },
                    extent(w, h),
                );
                at += len;
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        _: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        kept: &CallbackResources,
    ) {
        if let Some(screen) = kept.get::<Screen>()
            && let Some(planes) = &screen.planes
        {
            pass.set_pipeline(&screen.pipeline);
            pass.set_bind_group(0, &planes.group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
