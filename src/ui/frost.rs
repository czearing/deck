//! Frosted glass: what's already drawn under a panel, blurred. It's one copy on the graphics card, made only when a frame
//! is drawn anyway. Where that can't be done nothing is, and the panel's own see-through color is enough.
use super::*;
use eframe::egui_glow::{CallbackFn, ShaderVersion};
use eframe::glow::{self, HasContext as _};
use std::sync::{Arc, Mutex};

const CORNERS: &str = "
out vec2 at;
void main() {
    at = vec2(gl_VertexID & 1, gl_VertexID >> 1);
    gl_Position = vec4(at * 2.0 - 1.0, 0.0, 1.0);
}";

/// Each spot is a mix of ones around it from a small copy, the nearest counting most. The corners are cut round.
const BLUR: &str = "
precision mediump float;
uniform sampler2D under;
uniform vec2 size;
uniform float radius, small, much;
in vec2 at;
out vec4 color;
void main() {
    vec3 sum = vec3(0.0);
    float all = 0.0;
    for (int x = -3; x <= 3; x++) {
        for (int y = -3; y <= 3; y++) {
            float w = exp(-float(x * x + y * y) / 5.0);
            sum += texture(under, at + vec2(x, y) * exp2(small) * 0.75 / size, small).rgb * w;
            all += w;
        }
    }
    vec2 past = abs(at - 0.5) * size - size * 0.5 + radius;
    float edge = clamp(0.5 + radius - length(max(past, 0.0)), 0.0, 1.0) * much;
    color = vec4(sum / all * edge, edge);
}";

struct Glass {
    program: glow::Program,
    corners: glow::VertexArray,
    copy: glow::Texture,
}

/// None until first wanted, then whether it could be made.
type Kept = Arc<Mutex<Option<Option<Glass>>>>;

fn make(gl: &glow::Context) -> Option<Glass> {
    let version = ShaderVersion::get(gl);
    if !version.is_new_shader_interface() {
        return None;
    }
    // SAFETY: egui calls this with its own context current.
    unsafe {
        let program = gl.create_program().ok()?;
        for (kind, text) in [(glow::VERTEX_SHADER, CORNERS), (glow::FRAGMENT_SHADER, BLUR)] {
            let shader = gl.create_shader(kind).ok()?;
            gl.shader_source(shader, &format!("{}{text}", version.version_declaration()));
            gl.compile_shader(shader);
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            eprintln!("No blur: {}", gl.get_program_info_log(program));
            gl.delete_program(program);
            return None;
        }
        let copy = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(copy));
        for (what, how) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, what, how as i32);
        }
        Some(Glass { program, corners: gl.create_vertex_array().ok()?, copy })
    }
}

/// Blurs what's been drawn so far within `r`, as much of it as `much` from 0 to 1.
pub fn frost(p: &Painter, r: Rect, radius: f32, much: f32) {
    let kept = p.ctx().data_mut(|d| d.get_temp_mut_or_default::<Kept>(Id::new("frost")).clone());
    let draw = move |info: egui::PaintCallbackInfo, painter: &eframe::egui_glow::Painter| {
        let gl = painter.gl();
        let Ok(mut kept) = kept.lock() else { return };
        let Some(g) = kept.get_or_insert_with(|| make(gl)) else { return };
        let v = info.viewport_in_pixels();
        // SAFETY: as above, and egui sets its own state again afterwards.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(g.copy));
            gl.copy_tex_image_2d(glow::TEXTURE_2D, 0, glow::RGB, v.left_px, v.from_bottom_px, v.width_px, v.height_px, 0);
            gl.generate_mipmap(glow::TEXTURE_2D);
            gl.use_program(Some(g.program));
            let at = |name| gl.get_uniform_location(g.program, name);
            gl.uniform_1_i32(at("under").as_ref(), 0);
            gl.uniform_2_f32(at("size").as_ref(), v.width_px as f32, v.height_px as f32);
            gl.uniform_1_f32(at("radius").as_ref(), radius * info.pixels_per_point);
            // The same on every screen, however sharp.
            gl.uniform_1_f32(at("small").as_ref(), 2.0 + info.pixels_per_point.log2());
            gl.uniform_1_f32(at("much").as_ref(), much);
            gl.bind_vertex_array(Some(g.corners));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    };
    p.add(egui::PaintCallback { rect: r, callback: Arc::new(CallbackFn::new(draw)) });
}
