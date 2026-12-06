use std::sync::LazyLock;

use pumpkin_data::block_properties::COLLISION_SHAPES;
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_util::math::boundingbox::BoundingBox;

const EPSILON: f64 = 1.0E-7;

type Rect = [f64; 4];

struct OcclusionFaces([Box<[Rect]>; 6]);

static OCCLUSION_FACES: LazyLock<Box<[Option<OcclusionFaces>]>> = LazyLock::new(|| {
    (0..BlockStateId::COUNT)
        .map(|id| occlusion_faces(BlockStateId::new_or_air(id).to_state()))
        .collect()
});

/// The `useShapeForLightOcclusion` overrides in vanilla's block classes.
fn uses_shape_for_light_occlusion(block: &Block) -> bool {
    let name = block.name;
    name.ends_with("_slab")
        || name.ends_with("_stairs")
        || name.ends_with("_shelf")
        || name.ends_with("sculk_sensor")
        || matches!(
            name,
            "daylight_detector"
                | "enchanting_table"
                | "end_portal_frame"
                | "farmland"
                | "dirt_path"
                | "lectern"
                | "piston"
                | "sticky_piston"
                | "piston_head"
                | "sculk_shrieker"
                | "snow"
                | "stonecutter"
        )
}

fn occlusion_faces(state: &BlockState) -> Option<OcclusionFaces> {
    let block = Block::from_state_id(state.id);
    if !state.can_occlude() || !uses_shape_for_light_occlusion(block) {
        return None;
    }
    let shape_ids = if block == &Block::LECTERN || block == &Block::SCULK_SHRIEKER {
        state.collision_shapes
    } else {
        state.outline_shapes
    };
    let boxes: Vec<BoundingBox> = shape_ids
        .iter()
        .map(|&id| COLLISION_SHAPES[id as usize])
        .collect();
    Some(OcclusionFaces(
        BlockDirection::all().map(|dir| face_slice(&boxes, dir)),
    ))
}

fn face_slice(boxes: &[BoundingBox], dir: BlockDirection) -> Box<[Rect]> {
    boxes
        .iter()
        .filter_map(|b| {
            let (min, max) = (b.min, b.max);
            match dir {
                BlockDirection::Down => {
                    (min.y.abs() < EPSILON).then_some([min.x, min.z, max.x, max.z])
                }
                BlockDirection::Up => {
                    ((max.y - 1.0).abs() < EPSILON).then_some([min.x, min.z, max.x, max.z])
                }
                BlockDirection::North => {
                    (min.z.abs() < EPSILON).then_some([min.x, min.y, max.x, max.y])
                }
                BlockDirection::South => {
                    ((max.z - 1.0).abs() < EPSILON).then_some([min.x, min.y, max.x, max.y])
                }
                BlockDirection::West => {
                    (min.x.abs() < EPSILON).then_some([min.z, min.y, max.z, max.y])
                }
                BlockDirection::East => {
                    ((max.x - 1.0).abs() < EPSILON).then_some([min.z, min.y, max.z, max.y])
                }
            }
        })
        .collect()
}

fn face(state: &BlockState, dir: BlockDirection) -> &'static [Rect] {
    OCCLUSION_FACES
        .get(state.id.as_u16() as usize)
        .and_then(Option::as_ref)
        .map_or(&[], |faces| &faces.0[dir.to_index() as usize])
}

/// Vanilla `Shapes.faceShapeOccludes`.
fn covers_unit_square(a: &[Rect], b: &[Rect]) -> bool {
    if a.is_empty() && b.is_empty() {
        return false;
    }
    let rects = || a.iter().chain(b);
    let mut us: Vec<f64> = rects()
        .flat_map(|r| [r[0], r[2]])
        .chain([0.0, 1.0])
        .collect();
    let mut vs: Vec<f64> = rects()
        .flat_map(|r| [r[1], r[3]])
        .chain([0.0, 1.0])
        .collect();
    for axis in [&mut us, &mut vs] {
        axis.retain(|c| (0.0..=1.0).contains(c));
        axis.sort_by(f64::total_cmp);
        axis.dedup_by(|x, y| (*x - *y).abs() < EPSILON);
    }
    us.windows(2).all(|u| {
        let cu = f64::midpoint(u[0], u[1]);
        vs.windows(2).all(|v| {
            let cv = f64::midpoint(v[0], v[1]);
            rects().any(|r| r[0] <= cu && cu <= r[2] && r[1] <= cv && cv <= r[3])
        })
    })
}

/// Vanilla `LightEngine.isEmptyShape`.
#[must_use]
pub fn is_empty_shape(state: &BlockState) -> bool {
    OCCLUSION_FACES
        .get(state.id.as_u16() as usize)
        .is_none_or(Option::is_none)
}

/// Vanilla `LightEngine.shapeOccludes`: whether light can't cross from `from` into its neighbor `to` in `dir`.
#[must_use]
pub fn shape_occludes(from: &BlockState, to: &BlockState, dir: BlockDirection) -> bool {
    if is_empty_shape(from) && is_empty_shape(to) {
        return false;
    }
    covers_unit_square(face(from, dir), face(to, dir.opposite()))
}

/// Vanilla `ChunkSkyLightSources.isEdgeOccluded`: whether direct sky light stops between `top` and the block below it.
#[must_use]
pub fn is_edge_occluded(top: &BlockState, bottom: &BlockState) -> bool {
    bottom.opacity != 0 || shape_occludes(top, bottom, BlockDirection::Down)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(block: &Block) -> &'static BlockState {
        block.default_state
    }

    #[test]
    fn sky_passes_into_daylight_detector_but_not_below_it() {
        let air = state(&Block::AIR);
        let detector = state(&Block::DAYLIGHT_DETECTOR);
        assert!(!is_edge_occluded(air, detector));
        assert!(shape_occludes(detector, air, BlockDirection::Down));
        assert!(!shape_occludes(detector, air, BlockDirection::North));
    }

    #[test]
    fn hopper_does_not_use_its_shape_for_light() {
        let air = state(&Block::AIR);
        assert!(!shape_occludes(
            air,
            state(&Block::HOPPER),
            BlockDirection::Down
        ));
    }

    #[test]
    fn two_half_faces_together_occlude() {
        let low = [[0.0, 0.0, 1.0, 0.5]];
        let high = [[0.0, 0.5, 1.0, 1.0]];
        assert!(covers_unit_square(&low, &high));
        assert!(!covers_unit_square(&low, &[]));
    }
}
