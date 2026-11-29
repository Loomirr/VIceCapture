use super::*;

mod coefficients {
    include!("../../third_party/nis/coefficients.rs");
}

type Size = (u32, u32);

// SDR configuration and constant-buffer layout from NVIDIA's NIS_Config.h (SDK 1.0.3).
#[repr(C)]
struct Config {
    parameters: [f32; 18],
    input_viewport: [u32; 4],
    output_viewport: [u32; 4],
    reserved: [f32; 2],
}

impl Config {
    fn new(input: Size, output: Size, percent: u32) -> Self {
        let slider = percent.min(100) as f32 / 100.0 - 0.5;
        let (max_scale, min_scale) = if slider >= 0.0 {
            (1.25, 1.25)
        } else {
            (1.75, 1.0)
        };
        let strength_min = (0.4 + slider * min_scale * 1.2).max(0.0);
        let strength_max = 1.6 + slider * max_scale * 1.8;
        let limit_min = (0.14 + slider * min_scale * 0.32).max(0.1);
        let limit_max = 0.5 + slider * min_scale * 0.6;
        let (iw, ih) = (input.0 as f32, input.1 as f32);
        let (ow, oh) = (output.0 as f32, output.1 as f32);
        Self {
            parameters: [
                2.0 * 1127.0 / 1024.0,
                64.0 / 1024.0,
                2.0,
                1.0 / 8.0,
                1.0,
                1.0 / 255.0,
                0.45,
                1.0 / (0.9 - 0.45),
                strength_min,
                strength_max - strength_min,
                limit_min,
                limit_max - limit_min,
                iw / ow,
                ih / oh,
                1.0 / ow,
                1.0 / oh,
                1.0 / iw,
                1.0 / ih,
            ],
            input_viewport: [0, 0, input.0, input.1],
            output_viewport: [0, 0, output.0, output.1],
            reserved: [0.0; 2],
        }
    }
}

struct Output {
    size: Size,
    texture: Texture,
    uav: Option<ID3D11UnorderedAccessView>,
}

pub(super) struct Nis {
    scale: ID3D11ComputeShader,
    sharpen: ID3D11ComputeShader,
    tables: [Option<ID3D11ShaderResourceView>; 2],
    constants: ID3D11Buffer,
    configured: Option<(Size, Size, u32)>,
    downsample: Option<(Size, Texture)>,
    output: Option<Output>,
}

impl Nis {
    fn new(video: &Video) -> Result<Self> {
        let device = &video.device;
        let nvidia = video.vendor == 0x10de;
        let shader = |bytes: &[u8]| -> Result<ID3D11ComputeShader> {
            let mut result = None;
            unsafe {
                device.CreateComputeShader(bytes, None, Some(&mut result))?;
            }
            result.context("Creating NVIDIA Image Scaling shader")
        };
        let table = |data: &[[f32; 8]; 64]| -> Result<Option<ID3D11ShaderResourceView>> {
            let mut tex = None;
            let mut srv = None;
            unsafe {
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: 2,
                        Height: 64,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_IMMUTABLE,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    },
                    Some(&D3D11_SUBRESOURCE_DATA {
                        pSysMem: data.as_ptr().cast(),
                        SysMemPitch: 32,
                        SysMemSlicePitch: 0,
                    }),
                    Some(&mut tex),
                )?;
                device.CreateShaderResourceView(
                    &tex.context("Creating NIS coefficient texture")?,
                    None,
                    Some(&mut srv),
                )?;
            }
            Ok(srv)
        };
        let mut constants = None;
        unsafe {
            device.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Config>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut constants),
            )?;
        }
        Ok(Self {
            scale: shader(if nvidia {
                include_bytes!(concat!(env!("OUT_DIR"), "/nis_scale_128.cso"))
            } else {
                include_bytes!(concat!(env!("OUT_DIR"), "/nis_scale_256.cso"))
            })?,
            sharpen: shader(if nvidia {
                include_bytes!(concat!(env!("OUT_DIR"), "/nis_sharpen_128.cso"))
            } else {
                include_bytes!(concat!(env!("OUT_DIR"), "/nis_sharpen_256.cso"))
            })?,
            tables: [table(&coefficients::SCALE)?, table(&coefficients::USM)?],
            constants: constants.context("Creating NIS constant buffer")?,
            configured: None,
            downsample: None,
            output: None,
        })
    }
}

impl Video {
    pub(super) fn nis_image(
        &mut self,
        source: &Texture,
        mode: Mode,
        destination: Size,
        sharpness: u32,
    ) -> Result<Option<ID3D11ShaderResourceView>> {
        // NVScaler accepts 1–2× per dimension. Shrink before sharpening, and let the
        // final display blit handle magnification beyond 2×.
        let input = (
            mode.width.min(destination.0),
            mode.height.min(destination.1),
        );
        let output = (
            destination.0.min(input.0 * 2),
            destination.1.min(input.1 * 2),
        );
        let scaling = input != output;
        if !scaling && sharpness == 0 {
            return Ok(source.view.clone());
        }
        if self.nis.is_none() {
            self.nis = Some(Nis::new(self)?);
        }
        let mut view = source.view.clone();
        if input != (mode.width, mode.height) {
            let nis = self.nis.as_mut().unwrap();
            if nis
                .downsample
                .as_ref()
                .is_none_or(|(size, _)| *size != input)
            {
                nis.downsample = Some((input, unsafe {
                    Texture::create(&self.device, input.0, input.1, COLOR, true)?
                }));
            }
            let staging = &self.nis.as_ref().unwrap().downsample.as_ref().unwrap().1;
            self.scale_texture(source, mode, staging, input);
            view.clone_from(&staging.view);
        }
        let nis = self.nis.as_mut().unwrap();
        unsafe {
            if nis.output.as_ref().is_none_or(|o| o.size != output) {
                let texture = Texture::with_bindings(
                    &self.device,
                    output.0,
                    output.1,
                    COLOR,
                    D3D11_BIND_UNORDERED_ACCESS,
                )?;
                let mut uav = None;
                self.device
                    .CreateUnorderedAccessView(&texture.raw, None, Some(&mut uav))?;
                nis.output = Some(Output {
                    size: output,
                    texture,
                    uav,
                });
            }
            let target = nis.output.as_ref().unwrap();
            let ctx = &self.context;
            if nis.configured != Some((input, output, sharpness)) {
                let config = Config::new(input, output, sharpness);
                ctx.UpdateSubresource(&nis.constants, 0, None, (&raw const config).cast(), 0, 0);
                nis.configured = Some((input, output, sharpness));
            }
            ctx.CSSetShader(if scaling { &nis.scale } else { &nis.sharpen }, None);
            ctx.CSSetConstantBuffers(0, Some(&[Some(nis.constants.clone())]));
            ctx.CSSetSamplers(0, Some(&self.samplers[..1]));
            ctx.CSSetShaderResources(
                0,
                Some(&[view, nis.tables[0].clone(), nis.tables[1].clone()]),
            );
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&target.uav), None);
            ctx.Dispatch(
                output.0.div_ceil(32),
                output.1.div_ceil(if scaling { 24 } else { 32 }),
                1,
            );
            ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            ctx.CSSetShaderResources(0, Some(&[None, None, None]));
            Ok(target.texture.view.clone())
        }
    }
}
