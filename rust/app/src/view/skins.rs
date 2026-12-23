//! Pictures on objects.

use eframe::egui_wgpu::{
    RenderState,
    wgpu::{self, util::DeviceExt as _},
};
use std::sync::Arc;
use studio_mesh::{Image, Sampler};

/// A picture, and where it sits on a mesh.
#[derive(Clone)]
pub struct Skin {
    pub image: Arc<Image>,
    /// Six 32-bit numbers a triangle, as the library keeps them.
    pub places: Arc<Vec<u8>>,
    pub sampler: Sampler,
}

impl PartialEq for Skin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
            && Arc::ptr_eq(&self.places, &other.places)
            && self.sampler == other.sampler
    }
}

/// Puts pictures on the graphics card.
pub struct Skins {
    pub layout: wgpu::BindGroupLayout,
}

impl Skins {
    pub fn new(device: &wgpu::Device) -> Self {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let picture = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let look = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("picture"),
            entries: &[entry(0, picture), entry(1, look)],
        });
        Self { layout }
    }

    pub fn group(&self, state: &RenderState, skin: &Skin) -> wgpu::BindGroup {
        let device = &state.device;
        let (levels, bytes) = smaller_and_smaller(&skin.image);
        let texture = device.create_texture_with_data(
            &state.queue,
            &wgpu::TextureDescriptor {
                label: Some("picture"),
                size: wgpu::Extent3d {
                    width: skin.image.width,
                    height: skin.image.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &bytes,
        );
        // These are glTF's numbers.
        let wrap = |how: Option<u32>| match how {
            Some(33071) => wgpu::AddressMode::ClampToEdge,
            Some(33648) => wgpu::AddressMode::MirrorRepeat,
            _ => wgpu::AddressMode::Repeat,
        };
        let mix = |sharp: bool| {
            if sharp {
                wgpu::FilterMode::Nearest
            } else {
                wgpu::FilterMode::Linear
            }
        };
        let look = &skin.sampler;
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("picture"),
            address_mode_u: wrap(look.wrap_s),
            address_mode_v: wrap(look.wrap_t),
            mag_filter: mix(look.magnify == Some(9728)),
            min_filter: mix(matches!(look.minify, Some(9728 | 9984 | 9986))),
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..wgpu::SamplerDescriptor::default()
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("picture"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        })
    }
}

/// The picture followed by copies that are half as large each time, so it doesn't flicker from
/// far away. Four bytes a pixel.
fn smaller_and_smaller(image: &Image) -> (u32, Vec<u8>) {
    let (mut width, mut height) = (image.width as usize, image.height as usize);
    let pixels = image.rgb.as_chunks::<3>().0;
    let mut level: Vec<[u8; 4]> = pixels.iter().map(|[r, g, b]| [*r, *g, *b, 255]).collect();
    let mut bytes = level.as_flattened().to_vec();
    let mut levels = 1;
    while width.max(height) > 1 {
        let (across, down) = ((width / 2).max(1), (height / 2).max(1));
        let old = |x: usize, y: usize| level[y.min(height - 1) * width + x.min(width - 1)];
        let mut next = Vec::with_capacity(across * down);
        for (y, x) in (0..down).flat_map(|y| (0..across).map(move |x| (y, x))) {
            let four = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| old(2 * x + i, 2 * y + j));
            next.push([0, 1, 2, 3].map(|part| {
                let sum: u32 = four.iter().map(|pixel| u32::from(pixel[part])).sum();
                ((sum + 2) / 4) as u8
            }));
        }
        bytes.extend(next.as_flattened());
        (width, height, level) = (across, down, next);
        levels += 1;
    }
    (levels, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smaller_copies_are_averages_down_to_one_pixel() {
        let row = [
            [0, 0, 0],
            [100, 0, 40],
            [200, 80, 0],
            [100, 80, 0],
            [9, 9, 9],
        ];
        let image = Image {
            width: 5,
            height: 2,
            rgb: [row, row].as_flattened().as_flattened().to_vec(),
        };
        let (levels, bytes) = smaller_and_smaller(&image);
        assert_eq!(levels, 3);
        let pixels = bytes.as_chunks::<4>().0;
        assert_eq!(pixels.len(), 10 + 2 + 1);
        assert_eq!(pixels[1], [100, 0, 40, 255]);
        assert_eq!(
            pixels[10..],
            [[50, 0, 20, 255], [150, 80, 0, 255], [100, 40, 10, 255]]
        );
    }
}
