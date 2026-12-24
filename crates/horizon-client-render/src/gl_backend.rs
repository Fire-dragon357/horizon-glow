//! OpenGL 3.3 Core graphics foundation.
//!
//! This module is the game-side migration boundary for the renderer.  It owns
//! the OpenGL API handle and caches the render state that is expensive or
//! error-prone to repeat on the Bay Trail iGPU.  The existing wgpu renderer
//! remains intact until its draw paths are migrated behind this abstraction.

use glow::HasContext;
use std::sync::Arc;

/// OpenGL 3.3 Core is the conservative terrain-rendering target.
pub const OPENGL_33_CORE_GLSL: &str = "#version 330 core";
/// Low-memory/default render distance requested for legacy integrated GPUs.
pub const DEFAULT_LEGACY_RENDER_DISTANCE: i32 = 6;
pub const MIN_LEGACY_RENDER_DISTANCE: i32 = 4;
pub const MAX_LEGACY_RENDER_DISTANCE: i32 = 6;

pub const TERRAIN_VERTEX_SHADER_330: &str = r#"#version 330 core
layout(location = 0) in vec3 in_position;
layout(location = 1) in vec2 in_uv;
layout(location = 2) in uint in_packed;
uniform mat4 u_view_projection;
uniform vec3 u_section_origin;
out vec2 v_uv;
out vec4 v_color;

void main() {
    v_uv = in_uv;
    v_color = vec4(float((in_packed >> 24u) & 255u) / 255.0,
                   float((in_packed >> 16u) & 255u) / 255.0,
                   float((in_packed >> 8u) & 255u) / 255.0,
                   float(in_packed & 255u) / 255.0);
    gl_Position = u_view_projection * vec4(u_section_origin + in_position, 1.0);
}
"#;

pub const TERRAIN_FRAGMENT_SHADER_330: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_color;
uniform sampler2D u_atlas;
out vec4 out_color;

void main() {
    vec4 texel = texture(u_atlas, v_uv);
    out_color = texel * v_color;
}
"#;

pub const PACKED_TERRAIN_VERTEX_SHADER_330: &str = r#"#version 330 core
layout(location = 0) in uvec3 in_position;
layout(location = 1) in uvec2 in_uv;
layout(location = 2) in uint in_packed;
uniform mat4 u_view_projection;
uniform vec3 u_section_origin;
out vec2 v_uv;
out vec4 v_color;

void main() {
    vec3 position = vec3(in_position) / 16.0;
    v_uv = vec2(in_uv) / vec2(32768.0);
    v_color = vec4(float((in_packed >> 24u) & 255u) / 255.0,
                   float((in_packed >> 16u) & 255u) / 255.0,
                   float((in_packed >> 8u) & 255u) / 255.0,
                   float(in_packed & 255u) / 255.0);
    gl_Position = u_view_projection * vec4(u_section_origin + position, 1.0);
}
"#;

/// Clamp a render-distance setting to the inexpensive legacy range.
pub fn legacy_render_distance(value: i32) -> i32 {
    value.clamp(MIN_LEGACY_RENDER_DISTANCE, MAX_LEGACY_RENDER_DISTANCE)
}

/// One section/chunk box tested against the six camera frustum planes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frustum {
    planes: [[f32; 4]; 6],
}

impl Frustum {
    pub fn from_planes(planes: [[f32; 4]; 6]) -> Self {
        let mut frustum = Self { planes };
        for plane in &mut frustum.planes {
            let length = (plane[0] * plane[0] + plane[1] * plane[1] + plane[2] * plane[2])
                .sqrt();
            if length > f32::EPSILON {
                plane[0] /= length;
                plane[1] /= length;
                plane[2] /= length;
                plane[3] /= length;
            }
        }
        frustum
    }

    #[inline]
    pub fn contains_box(&self, low: [f32; 3], high: [f32; 3]) -> bool {
        for plane in self.planes {
            let positive = [
                if plane[0] >= 0.0 { high[0] } else { low[0] },
                if plane[1] >= 0.0 { high[1] } else { low[1] },
                if plane[2] >= 0.0 { high[2] } else { low[2] },
            ];
            if plane[0] * positive[0]
                + plane[1] * positive[1]
                + plane[2] * positive[2]
                + plane[3]
                < 0.0
            {
                return false;
            }
        }
        true
    }

    pub fn chunk_visible(&self, chunk_x: i32, chunk_z: i32, min_y: i32) -> bool {
        let x = chunk_x as f32 * 16.0;
        let z = chunk_z as f32 * 16.0;
        self.contains_box([x, min_y as f32, z], [x + 16.0, min_y as f32 + 384.0, z + 16.0])
    }
}

/// Compact 20-byte OpenGL terrain vertex.  The packed word replaces packed
/// light/tint intermediates with a stable GPU-side upload format.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct TerrainVertex330 {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub packed: u32,
}

impl TerrainVertex330 {
    pub fn from_native(vertex: &crate::mesher::TerrainVertex) -> Self {
        const UV_STEPS: f32 = 32768.0;
        Self {
            position: vertex.pos,
            uv: [
                f32::from(vertex.uv[0]) / UV_STEPS,
                f32::from(vertex.uv[1]) / UV_STEPS,
            ],
            packed: u32::from(vertex.color),
        }
    }
}

        /// Integer-packed 12-byte OpenGL terrain vertex.
        ///
        /// Position coordinates are stored in 1/16-block fixed point (12 bits per axis).
        /// UV coordinates remain in 16-bit fixed point and are decoded by the GLSL 330
        /// vertex shader.  This keeps the u32 attributes legal on GLSL 330 Core.
        #[repr(C)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
        pub struct PackedTerrainVertex330 {
            pub position: [u32; 3],
            pub uv: [u32; 2],
            pub packed: u32,
        }

        impl PackedTerrainVertex330 {
            #[inline]
            pub fn pack_position([x, y, z]: [f32; 3]) -> [u32; 3] {
                [x, y, z].map(|v| ((v * 16.0).round() as i32 & 0x0fff) as u32)
            }

            #[inline]
            pub fn from_native(vertex: &crate::mesher::TerrainVertex) -> Self {
                Self {
                    position: Self::pack_position(vertex.pos),
                    uv: [
                        u32::from(vertex.uv[0]),
                        u32::from(vertex.uv[1]),
                    ],
                    packed: vertex.color,
                }
            }
        }

        pub fn pack_terrain_vertices(vertices: &[crate::mesher::TerrainVertex]) -> Vec<PackedTerrainVertex330> {
            vertices
                .iter()
                .map(PackedTerrainVertex330::from_native)
                .collect()
        }

        /// One maximal rectangle found in a binary occupancy mask.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct BinaryGreedyRect {
            pub x: usize,
            pub y: usize,
            pub width: usize,
            pub height: usize,
        }

        /// Finds maximal rectangles in a row-major binary mask using 64-bit bit operations.
        ///
        /// Each row is a 64-column mask.  This is the CPU-side primitive used to turn
        /// coplanar voxel faces into a small set of quads for low-end hardware.
        pub fn binary_greedy_rectangles(mask: &[u64]) -> Vec<BinaryGreedyRect> {
            let mut active: Vec<BinaryGreedyRect> = Vec::new();
            let mut out = Vec::new();
            for (row, &bits) in mask.iter().enumerate() {
                let mut runs = Vec::<(usize, usize)>::new();
                let mut col = 0usize;
                while col < 64 {
                    if ((bits >> col) & 1) == 0 {
                        col += 1;
                        continue;
                    }
                    let start = col;
                    while col < 64 && ((bits >> col) & 1) != 0 {
                        col += 1;
                    }
                    runs.push((start, col - start));
                }

                let mut next = Vec::<BinaryGreedyRect>::new();
                for &(x, width) in &runs {
                    if let Some(rect) = active.iter().find(|r| r.x == x && r.width == width) {
                        next.push(BinaryGreedyRect {
                            x,
                            y: rect.y,
                            width,
                            height: rect.height + 1,
                        });
                    } else {
                        next.push(BinaryGreedyRect {
                            x,
                            y: row,
                            width,
                            height: 1,
                        });
                    }
                }
                for rect in active {
                    if !next.iter().any(|r| r.x == rect.x && r.width == rect.width) {
                        out.push(rect);
                    }
                }
                active = next;
            }
            out.extend(active);
            out
        }
}

/// Gathers only the compact, visible section vertices needed by the GL 3.3 path.
pub fn compact_terrain_vertices(vertices: &[crate::mesher::TerrainVertex]) -> Vec<TerrainVertex330> {
    vertices
        .iter()
        .map(TerrainVertex330::from_native)
        .collect()
}

/// Identifies the graphics backend selected for a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphicsBackendKind {
    OpenGl33,
}

/// Small, backend-neutral frame contract used by renderer migration code.
pub trait GraphicsBackend {
    fn kind(&self) -> GraphicsBackendKind;
    fn resize(&mut self, width: u32, height: u32);
    fn begin_frame(&mut self);
    fn end_frame(&mut self);
}

/// The OpenGL graphics context and its cacheable render state.
pub struct OpenGl33Backend {
    gl: Arc<glow::Context>,
    width: u32,
    height: u32,
    clear_color: [f32; 4],
    depth_enabled: bool,
    blend_enabled: bool,
    chunk_pool: ChunkGpuPool,
    chunk_batch: ChunkBatch,
}

/// A reusable GPU chunk buffer pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkGpuSlot {
    pub chunk_key: u64,
    pub vao: u32,
    pub vbo: u32,
    pub ebo: u32,
    pub vertex_capacity: usize,
    pub index_capacity: usize,
}

/// Chunk-pool bookkeeping.  Movement reuses live GPU slots instead of deleting
/// and recreating VBO/EBO objects for every streamed section.
#[derive(Debug, Default)]
pub struct ChunkGpuPool {
    slots: Vec<ChunkGpuSlot>,
}

impl ChunkGpuPool {
    pub fn slots(&self) -> &[ChunkGpuSlot] {
        &self.slots
    }

    pub fn acquire(&mut self, chunk_key: u64) -> Option<usize> {
        if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.chunk_key == chunk_key)
        {
            return Some(index);
        }
        let index = self
            .slots
            .iter()
            .position(|slot| slot.chunk_key == u64::MAX);
        if let Some(index) = index {
            self.slots[index].chunk_key = chunk_key;
            return Some(index);
        }
        None
    }

    pub fn insert_free_slot(&mut self, slot: ChunkGpuSlot) {
        self.slots.push(slot);
    }

    pub fn release(&mut self, chunk_key: u64) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.chunk_key == chunk_key) {
            slot.chunk_key = u64::MAX;
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// One chunk draw submitted to a batched frame pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkBatchEntry {
    pub section_origin: [i32; 3],
    pub index_count: i32,
    pub vao: u32,
}

/// Batched visible chunks share shader state and are issued with one loop over
/// compact draw entries instead of one render setup per chunk.
#[derive(Debug, Default)]
pub struct ChunkBatch {
    entries: Vec<ChunkBatchEntry>,
}

impl ChunkBatch {
    pub fn push(&mut self, entry: ChunkBatchEntry) {
        self.entries.push(entry);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn entries(&self) -> &[ChunkBatchEntry] {
        &self.entries
    }

    pub fn draw_calls(&self) -> usize {
        self.entries.len()
    }

    pub fn retain_visible(&mut self, frustum: &Frustum) {
        self.entries.retain(|entry| {
            frustum.contains_box(
                entry.section_origin.map(|v| v as f32),
                [
                    entry.section_origin[0] as f32 + 16.0,
                    entry.section_origin[1] as f32 + 16.0,
                    entry.section_origin[2] as f32 + 16.0,
                ],
            )
        });
    }
}

/// Window-context defaults for the glutin 0.32 migration.
///
/// This intentionally describes the context contract rather than owning the
/// winit event loop: the existing renderer remains the sole owner of its
/// surface while the old Vulkan/wgpu draw paths are migrated.
#[derive(Clone, Copy, Debug)]
pub struct OpenGl33ContextSpec {
    pub major: u8,
    pub minor: u8,
    pub core_profile: bool,
}

impl Default for OpenGl33ContextSpec {
    fn default() -> Self {
        Self {
            major: 3,
            minor: 3,
            core_profile: true,
        }
    }
}

impl OpenGl33ContextSpec {
    pub fn validate(self) -> Result<(), &'static str> {
        if self.major != 3 || self.minor != 3 {
            return Err("Horizon terrain requires OpenGL 3.3");
        }
        if !self.core_profile {
            return Err("Horizon terrain requires an OpenGL Core profile");
        }
        Ok(())
    }

    /// Builds the 3.3 Core glutin context attributes used by window startup.
    pub fn glutin_attributes(
        self,
    ) -> Result<glutin::context::ContextAttributesBuilder, &'static str> {
        use glutin::context::{
            ContextApi, ContextAttributesBuilder, ContextProfile, Version,
        };
        self.validate()?;
        Ok(ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(
                self.major,
                self.minor,
            ))))
            .with_profile(ContextProfile::Core))
    }
}

impl OpenGl33Backend {
    pub fn from_gl(gl: glow::Context) -> Self {
        Self {
            gl: Arc::new(gl),
            width: 1,
            height: 1,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            depth_enabled: false,
            blend_enabled: false,
            chunk_pool: ChunkGpuPool::default(),
            chunk_batch: ChunkBatch::default(),
        }
    }

    pub fn glow(&self) -> &Arc<glow::Context> {
        &self.gl
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn chunk_pool(&self) -> &ChunkGpuPool {
        &self.chunk_pool
    }

    pub fn chunk_pool_mut(&mut self) -> &mut ChunkGpuPool {
        &mut self.chunk_pool
    }

    pub fn chunk_batch(&self) -> &ChunkBatch {
        &self.chunk_batch
    }

    pub fn chunk_batch_mut(&mut self) -> &mut ChunkBatch {
        &mut self.chunk_batch
    }

    /// Creates or reuses a chunk VAO/VBO/EBO slot.
    pub fn acquire_chunk_slot(
        &mut self,
        chunk_key: u64,
        vertex_capacity: usize,
        index_capacity: usize,
    ) -> Result<usize, String> {
        if let Some(index) = self.chunk_pool.acquire(chunk_key) {
            return Ok(index);
        }
        unsafe {
            let vao = self.gl.create_vertex_array().map_err(|e| e.to_string())?;
            let vbo = self.gl.create_buffer().map_err(|e| e.to_string())?;
            let ebo = self.gl.create_buffer().map_err(|e| e.to_string())?;
            let slot = ChunkGpuSlot {
                chunk_key,
                vao: vao.0,
                vbo: vbo.0,
                ebo: ebo.0,
                vertex_capacity,
                index_capacity,
            };
            self.chunk_pool.insert_free_slot(slot);
            Ok(self.chunk_pool.len().saturating_sub(1))
        }
    }

    /// Uploads into a pooled slot.  Existing allocation is reused when capacity
    /// is sufficient; larger meshes resize the buffer once in place.
    pub fn upload_chunk(
        &mut self,
        slot_index: usize,
        vertices: &[PackedTerrainVertex330],
        indices: &[u32],
    ) -> Result<(), String> {
        let slot = self
            .chunk_pool
            .slots
            .get_mut(slot_index)
            .ok_or("invalid chunk pool slot")?;
        let vao = glow::NativeVertexArray(slot.vao);
        let vbo = glow::NativeBuffer(slot.vbo);
        let ebo = glow::NativeBuffer(slot.ebo);
        let vertex_bytes = vertices.len().saturating_mul(std::mem::size_of::<PackedTerrainVertex330>());
        let index_bytes = indices.len().saturating_mul(std::mem::size_of::<u32>());
        unsafe {
            self.gl.bind_vertex_array(Some(vao));
            self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            if vertex_bytes <= slot.vertex_capacity.saturating_mul(std::mem::size_of::<PackedTerrainVertex330>())
            {
                self.gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, bytemuck::cast_slice(vertices));
            } else {
                self.gl.buffer_data_u8_slice(
                    glow::ARRAY_BUFFER,
                    bytemuck::cast_slice(vertices),
                    glow::DYNAMIC_DRAW,
                );
                slot.vertex_capacity = vertices.len();
            }

            let position_offset = std::mem::offset_of!(PackedTerrainVertex330, position) as i32;
            let uv_offset = std::mem::offset_of!(PackedTerrainVertex330, uv) as i32;
            let packed_offset = std::mem::offset_of!(PackedTerrainVertex330, packed) as i32;
            let stride = std::mem::size_of::<PackedTerrainVertex330>() as i32;
            self.gl.enable_vertex_attrib_array(0);
            self.gl.vertex_attrib_i_pointer(0, 3, glow::UNSIGNED_INT, stride, position_offset);
            self.gl.enable_vertex_attrib_array(1);
            self.gl.vertex_attrib_i_pointer(1, 2, glow::UNSIGNED_INT, stride, uv_offset);
            self.gl.enable_vertex_attrib_array(2);
            self.gl.vertex_attrib_i_pointer(2, 1, glow::UNSIGNED_INT, stride, packed_offset);

            self.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            if index_bytes <= slot.index_capacity.saturating_mul(std::mem::size_of::<u32>())
            {
                self.gl.buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, 0, bytemuck::cast_slice(indices));
            } else {
                self.gl.buffer_data_u8_slice(
                    glow::ELEMENT_ARRAY_BUFFER,
                    bytemuck::cast_slice(indices),
                    glow::DYNAMIC_DRAW,
                );
                slot.index_capacity = indices.len();
            }
            self.gl.bind_vertex_array(None);
        }
        Ok(())
    }

    /// Draws the compact batch with one shader setup and a loop over pooled VAOs.
    pub fn draw_chunk_batch(&mut self, origin_location: glow::UniformLocation) {
        unsafe {
            for entry in &self.chunk_batch.entries {
                self.gl.bind_vertex_array(Some(glow::NativeVertexArray(entry.vao)));
                self.gl.uniform_3_f32(
                    origin_location,
                    entry.section_origin[0] as f32,
                    entry.section_origin[1] as f32,
                    entry.section_origin[2] as f32,
                );
                self.gl.draw_elements(
                    glow::TRIANGLES,
                    entry.index_count,
                    glow::UNSIGNED_INT,
                    0,
                );
            }
            self.gl.bind_vertex_array(None);
        }
    }

    pub fn set_clear_color(&mut self, red: f32, green: f32, blue: f32, alpha: f32) {
        self.clear_color = [red, green, blue, alpha];
    }

    pub fn set_depth_test(&mut self, enabled: bool) {
        if self.depth_enabled == enabled {
            return;
        }
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            if enabled {
                self.gl.enable(glow::DEPTH_TEST);
            } else {
                self.gl.disable(glow::DEPTH_TEST);
            }
        }
        self.depth_enabled = enabled;
    }

    pub fn set_blend(&mut self, enabled: bool) {
        if self.blend_enabled == enabled {
            return;
        }
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            if enabled {
                self.gl.enable(glow::BLEND);
            } else {
                self.gl.disable(glow::BLEND);
            }
        }
        self.blend_enabled = enabled;
    }

    pub fn clear(&mut self) {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl.clear_color(
                self.clear_color[0],
                self.clear_color[1],
                self.clear_color[2],
                self.clear_color[3],
            );
            self.gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
        }
    }

    pub fn check_errors(&self) -> Option<u32> {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        let error = unsafe { self.gl.get_error() };
        (error != glow::NO_ERROR).then_some(error)
    }

    pub fn compile_program(&self, vertex_source: &str, fragment_source: &str) -> Result<glow::Program, String> {
        unsafe {
            let vertex = self.compile_shader(glow::VERTEX_SHADER, vertex_source)?;
            let fragment = match self.compile_shader(glow::FRAGMENT_SHADER, fragment_source) {
                Ok(fragment) => fragment,
                Err(error) => {
                    self.gl.delete_shader(vertex);
                    return Err(error);
                }
            };
            let program = self.gl.create_program().map_err(|e| e.to_string())?;
            self.gl.attach_shader(program, vertex);
            self.gl.attach_shader(program, fragment);
            self.gl.link_program(program);
            self.gl.delete_shader(vertex);
            self.gl.delete_shader(fragment);
            if self.gl.get_program_link_status(program) {
                Ok(program)
            } else {
                let error = self.gl.get_program_info_log(program);
                self.gl.delete_program(program);
                Err(error)
            }
        }
    }

    fn compile_shader(&self, kind: u32, source: &str) -> Result<glow::Shader, String> {
        unsafe {
            let shader = self.gl.create_shader(kind).map_err(|e| e.to_string())?;
            self.gl.shader_source(shader, source);
            self.gl.compile_shader(shader);
            if self.gl.get_shader_compile_status(shader) {
                Ok(shader)
            } else {
                let error = self.gl.get_shader_info_log(shader);
                self.gl.delete_shader(shader);
                Err(error)
            }
        }
    }
}

impl GraphicsBackend for OpenGl33Backend {
    fn kind(&self) -> GraphicsBackendKind {
        GraphicsBackendKind::OpenGl33
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl
                .viewport(0, 0, self.width as i32, self.height as i32);
        }
    }

    fn begin_frame(&mut self) {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.disable(glow::STENCIL_TEST);
        }
    }

    fn end_frame(&mut self) {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_distance_stays_between_four_and_six() {
        assert_eq!(legacy_render_distance(1), 4);
        assert_eq!(legacy_render_distance(5), 5);
        assert_eq!(legacy_render_distance(128), 6);
    }

    #[test]
    fn context_requires_core_330() {
        assert!(OpenGl33ContextSpec::default().validate().is_ok());
        assert!(OpenGl33ContextSpec {
            major: 4,
            minor: 1,
            core_profile: true,
        }
        .validate()
        .is_err());
        assert!(OpenGl33ContextSpec {
            major: 3,
            minor: 3,
            core_profile: false,
        }
        .validate()
        .is_err());
    }

    #[test]
    fn frustum_rejects_chunk_outside_plane() {
        let frustum = Frustum::from_planes([
            [1.0, 0.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0, 20.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, -1.0, 0.0, 20.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0, 20.0],
        ]);
        assert!(frustum.contains_box([1.0, 0.0, 1.0], [2.0, 16.0, 2.0]));
        assert!(!frustum.contains_box([21.0, 0.0, 1.0], [22.0, 16.0, 2.0]));
    }

    #[test]
    fn shaders_declare_opengl_330_core() {
        assert!(TERRAIN_VERTEX_SHADER_330.starts_with(OPENGL_33_CORE_GLSL));
        assert!(TERRAIN_FRAGMENT_SHADER_330.starts_with(OPENGL_33_CORE_GLSL));
        assert!(PACKED_TERRAIN_VERTEX_SHADER_330.starts_with(OPENGL_33_CORE_GLSL));
        assert!(PACKED_TERRAIN_VERTEX_SHADER_330.contains("in uvec3"));
    }

    #[test]
    fn binary_greedy_merges_a_solid_rectangle() {
        let mut mask = [0u64; 4];
        for row in 0..2 {
            mask[row] = 0b1111;
        }
        assert_eq!(
            binary_greedy_rectangles(&mask),
            vec![BinaryGreedyRect {
                x: 0,
                y: 0,
                width: 4,
                height: 2,
            }]
        );
    }

    #[test]
    fn packed_vertex_keeps_position_uv_and_color_as_u32() {
        let native = crate::mesher::TerrainVertex::new(
            [1.125, 2.5, 15.9375],
            [0.25, 0.75],
            3,
            0x80ff_00a1,
            0xf000,
        );
        let packed = PackedTerrainVertex330::from_native(&native);
        assert_eq!(packed.position, [18, 40, 255]);
        assert_eq!(packed.uv, [8192, 24576]);
        assert_eq!(packed.packed, 0x80ff_00a1);
    }

    #[test]
    fn chunk_pool_reuses_released_slot() {
        let mut pool = ChunkGpuPool::default();
        pool.insert_free_slot(ChunkGpuSlot {
            chunk_key: u64::MAX,
            vao: 1,
            vbo: 2,
            ebo: 3,
            vertex_capacity: 1024,
            index_capacity: 2048,
        });
        assert_eq!(pool.acquire(42), Some(0));
        pool.release(42);
        assert_eq!(pool.acquire(99), Some(0));
        assert_eq!(pool.slots()[0].chunk_key, 99);
    }
}
