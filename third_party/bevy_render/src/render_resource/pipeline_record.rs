//! Oxide: a pipeline as it can be written in a file, to make it before anybody asks for it.
//!
//! A pipeline is known only when something is drawn with it for the first time, and making it
//! takes long enough to be seen. What a game asked for once it will ask for again: the list of
//! its pipelines, with the shaders by name, is all that is needed to have them ready.

use super::shader_cache::hash_of;
use alloc::{borrow::Cow, boxed::Box, format, string::String, vec::Vec};
use bevy_asset::{AssetId, Handle};
use bevy_material::descriptor::{
    BindGroupLayoutDescriptor, ComputePipelineDescriptor, FragmentState, MeshPipelineDescriptor,
    MeshState, PipelineDescriptor, RenderPipelineDescriptor, TaskState, VertexState,
};
use bevy_mesh::VertexBufferLayout;
use bevy_shader::{Shader, ShaderDefVal};
use serde::{Deserialize, Serialize};
use wgpu::{
    BindGroupLayoutEntry, ColorTargetState, DepthStencilState, MultisampleState, PrimitiveState,
    VertexAttribute, VertexStepMode,
};

/// A render, compute or mesh pipeline, with its shaders by name ([`Shader::path`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedPipeline {
    label: Option<String>,
    layout: Vec<(String, Vec<BindGroupLayoutEntry>)>,
    immediate_size: u32,
    zero_initialize_workgroup_memory: bool,
    stages: Stages,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Stages {
    Compute(Stage),
    Render { vertex: Stage, buffers: Vec<(u64, VertexStepMode, Vec<VertexAttribute>)>, raster: Raster },
    Mesh { task: Option<Stage>, mesh: Stage, raster: Raster },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Raster {
    primitive: PrimitiveState,
    depth_stencil: Option<DepthStencilState>,
    multisample: MultisampleState,
    fragment: Option<(Stage, Vec<Option<ColorTargetState>>)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Stage {
    shader: String,
    defs: Vec<ShaderDefVal>,
    entry_point: Option<String>,
    constants: Vec<(String, f64)>,
}

/// The shaders of a pipeline in the order of [`shaders_of`].
pub(super) type StageShaders = [AssetId<Shader>; 3];

/// Vertex or mesh or compute, fragment, task. A stage that is not there has the first.
pub(super) fn shaders_of(descriptor: &PipelineDescriptor) -> StageShaders {
    match descriptor {
        PipelineDescriptor::RenderPipelineDescriptor(d) => {
            let first = d.vertex.shader.id();
            [first, d.fragment.as_ref().map_or(first, |f| f.shader.id()), first]
        }
        PipelineDescriptor::ComputePipelineDescriptor(d) => [d.shader.id(); 3],
        PipelineDescriptor::MeshPipelineDescriptor(d) => {
            let first = d.mesh.shader.id();
            [
                first,
                d.fragment.as_ref().map_or(first, |f| f.shader.id()),
                d.task.as_ref().map_or(first, |t| t.shader.id()),
            ]
        }
    }
}

type Constants = Vec<(Cow<'static, str>, f64)>;

impl Stage {
    fn of(shader: &str, defs: &[ShaderDefVal], entry_point: &Option<Cow<'static, str>>, constants: &Constants) -> Self {
        Self {
            shader: shader.into(),
            defs: defs.to_vec(),
            entry_point: entry_point.as_ref().map(|name| name.clone().into_owned()),
            constants: constants.iter().map(|(name, value)| (name.clone().into_owned(), *value)).collect(),
        }
    }

    fn entry_point(&self) -> Option<Cow<'static, str>> {
        self.entry_point.clone().map(Cow::Owned)
    }

    fn constants(&self) -> Constants {
        self.constants.iter().map(|(name, value)| (Cow::Owned(name.clone()), *value)).collect()
    }
}

impl Raster {
    fn fragment(&self) -> Option<FragmentState> {
        self.fragment.as_ref().map(|(stage, targets)| FragmentState {
            shader: Handle::default(),
            shader_defs: stage.defs.clone(),
            entry_point: stage.entry_point(),
            targets: targets.clone(),
            constants: stage.constants(),
        })
    }
}

impl RecordedPipeline {
    /// `None` when a shader has no name of its own.
    pub(super) fn of<'n>(descriptor: &PipelineDescriptor, name: impl Fn(AssetId<Shader>) -> Option<&'n str>) -> Option<Self> {
        let [first, second, third] = shaders_of(descriptor).map(name);
        let first = first?;
        let fragment = |fragment: &Option<FragmentState>| match fragment {
            Some(f) => Some(Some((Stage::of(second?, &f.shader_defs, &f.entry_point, &f.constants), f.targets.clone()))),
            None => Some(None),
        };
        let layouts = |layout: &[BindGroupLayoutDescriptor]| {
            layout.iter().map(|layout| (layout.label.clone().into_owned(), layout.entries.clone())).collect()
        };
        let label = |label: &Option<Cow<'static, str>>| label.as_ref().map(|label| label.clone().into_owned());
        Some(match descriptor {
            PipelineDescriptor::RenderPipelineDescriptor(d) => Self {
                label: label(&d.label),
                layout: layouts(&d.layout),
                immediate_size: d.immediate_size,
                zero_initialize_workgroup_memory: d.zero_initialize_workgroup_memory,
                stages: Stages::Render {
                    vertex: Stage::of(first, &d.vertex.shader_defs, &d.vertex.entry_point, &d.vertex.constants),
                    buffers: d.vertex.buffers.iter().map(|b| (b.array_stride, b.step_mode, b.attributes.clone())).collect(),
                    raster: Raster {
                        primitive: d.primitive,
                        depth_stencil: d.depth_stencil.clone(),
                        multisample: d.multisample,
                        fragment: fragment(&d.fragment)?,
                    },
                },
            },
            PipelineDescriptor::ComputePipelineDescriptor(d) => Self {
                label: label(&d.label),
                layout: layouts(&d.layout),
                immediate_size: d.immediate_size,
                zero_initialize_workgroup_memory: d.zero_initialize_workgroup_memory,
                stages: Stages::Compute(Stage::of(first, &d.shader_defs, &d.entry_point, &d.constants)),
            },
            PipelineDescriptor::MeshPipelineDescriptor(d) => Self {
                label: label(&d.label),
                layout: layouts(&d.layout),
                immediate_size: d.immediate_size,
                zero_initialize_workgroup_memory: d.zero_initialize_workgroup_memory,
                stages: Stages::Mesh {
                    task: match &d.task {
                        Some(t) => Some(Stage::of(third?, &t.shader_defs, &t.entry_point, &t.constants)),
                        None => None,
                    },
                    mesh: Stage::of(first, &d.mesh.shader_defs, &d.mesh.entry_point, &d.mesh.constants),
                    raster: Raster {
                        primitive: d.primitive,
                        depth_stencil: d.depth_stencil.clone(),
                        multisample: d.multisample,
                        fragment: fragment(&d.fragment)?,
                    },
                },
            },
        })
    }

    /// The same for two pipelines that are the same, whatever their labels.
    pub fn key(&self) -> u128 {
        let layouts: Vec<_> = self.layout.iter().map(|(_, entries)| entries).collect();
        hash_of(&format!("{layouts:?} {} {} {:?}", self.immediate_size, self.zero_initialize_workgroup_memory, self.stages))
    }

    /// The names of its shaders, with repetitions.
    pub fn shaders(&self) -> impl Iterator<Item = &str> {
        let (first, raster, task) = match &self.stages {
            Stages::Compute(stage) => (stage, None, None),
            Stages::Render { vertex, raster, .. } => (vertex, Some(raster), None),
            Stages::Mesh { task, mesh, raster } => (mesh, Some(raster), task.as_ref()),
        };
        let fragment = raster.and_then(|raster| raster.fragment.as_ref()).map(|(stage, _)| stage);
        [Some(first), fragment, task].into_iter().flatten().map(|stage| stage.shader.as_str())
    }

    /// The pipeline, with its shaders apart: a handle cannot be made from a name. `None` while
    /// one of them is not there.
    pub(super) fn restore(&self, id: impl Fn(&str) -> Option<AssetId<Shader>>) -> Option<(PipelineDescriptor, StageShaders)> {
        let label = self.label.clone().map(Cow::Owned);
        let layout = self.layout.iter().map(|(label, entries)| BindGroupLayoutDescriptor { label: Cow::Owned(label.clone()), entries: entries.clone() }).collect();
        let of = |stage: &Stage| id(&stage.shader);
        let fragment_id = |raster: &Raster, first| match &raster.fragment {
            Some((stage, _)) => of(stage),
            None => Some(first),
        };
        Some(match &self.stages {
            Stages::Compute(stage) => {
                let descriptor = ComputePipelineDescriptor {
                    label,
                    layout,
                    immediate_size: self.immediate_size,
                    shader: Handle::default(),
                    shader_defs: stage.defs.clone(),
                    entry_point: stage.entry_point(),
                    zero_initialize_workgroup_memory: self.zero_initialize_workgroup_memory,
                    constants: stage.constants(),
                };
                (PipelineDescriptor::ComputePipelineDescriptor(Box::new(descriptor)), [of(stage)?; 3])
            }
            Stages::Render { vertex, buffers, raster } => {
                let first = of(vertex)?;
                let descriptor = RenderPipelineDescriptor {
                    label,
                    layout,
                    immediate_size: self.immediate_size,
                    vertex: VertexState {
                        shader: Handle::default(),
                        shader_defs: vertex.defs.clone(),
                        entry_point: vertex.entry_point(),
                        buffers: buffers
                            .iter()
                            .map(|(array_stride, step_mode, attributes)| VertexBufferLayout {
                                array_stride: *array_stride,
                                step_mode: *step_mode,
                                attributes: attributes.clone(),
                            })
                            .collect(),
                        constants: vertex.constants(),
                    },
                    primitive: raster.primitive,
                    depth_stencil: raster.depth_stencil.clone(),
                    multisample: raster.multisample,
                    fragment: raster.fragment(),
                    zero_initialize_workgroup_memory: self.zero_initialize_workgroup_memory,
                };
                (PipelineDescriptor::RenderPipelineDescriptor(Box::new(descriptor)), [first, fragment_id(raster, first)?, first])
            }
            Stages::Mesh { task, mesh, raster } => {
                let first = of(mesh)?;
                let third = match task {
                    Some(stage) => of(stage)?,
                    None => first,
                };
                let descriptor = MeshPipelineDescriptor {
                    label,
                    layout,
                    immediate_size: self.immediate_size,
                    task: task.as_ref().map(|stage| TaskState {
                        shader: Handle::default(),
                        shader_defs: stage.defs.clone(),
                        entry_point: stage.entry_point(),
                        constants: stage.constants(),
                    }),
                    mesh: MeshState {
                        shader: Handle::default(),
                        shader_defs: mesh.defs.clone(),
                        entry_point: mesh.entry_point(),
                        constants: mesh.constants(),
                    },
                    primitive: raster.primitive,
                    depth_stencil: raster.depth_stencil.clone(),
                    multisample: raster.multisample,
                    fragment: raster.fragment(),
                    zero_initialize_workgroup_memory: self.zero_initialize_workgroup_memory,
                };
                (PipelineDescriptor::MeshPipelineDescriptor(Box::new(descriptor)), [first, fragment_id(raster, first)?, third])
            }
        })
    }
}
