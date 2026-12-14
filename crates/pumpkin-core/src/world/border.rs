use pumpkin_protocol::java::client::play::{
    CInitializeWorldBorder, CSetBorderCenter, CSetBorderLerpSize, CSetBorderSize,
    CSetBorderWarningDelay, CSetBorderWarningDistance,
};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world_info::data_files::WorldBorderData;
pub use pumpkin_world::world_info::data_files::{
    WORLD_BORDER_MAX_CENTER_COORDINATE as MAX_CENTER_COORDINATE, WORLD_BORDER_MAX_SIZE as MAX_SIZE,
};

use crate::entity::Entity;
use crate::net::java::JavaClient;

use super::World;

/// Vanilla `WorldBorder.absoluteMaxSize`, the default `max-world-size`.
const DEFAULT_ABSOLUTE_MAX_SIZE: i32 = 29_999_984;

/// Vanilla `WorldBorder.StaticBorderExtent` and `MovingBorderExtent`.
#[derive(Clone, Copy)]
enum BorderExtent {
    Static {
        size: f64,
    },
    Moving {
        from: f64,
        to: f64,
        lerp_duration: f64,
        lerp_progress: i64,
        size: f64,
        previous_size: f64,
    },
}

impl BorderExtent {
    fn lerp(from: f64, to: f64, duration: i64) -> Self {
        if from == to {
            return Self::Static { size: to };
        }
        let lerp_duration = duration as f64;
        let size = Self::calculate_size(from, to, lerp_duration, duration);
        Self::Moving {
            from,
            to,
            lerp_duration,
            lerp_progress: duration,
            size,
            previous_size: size,
        }
    }

    fn calculate_size(from: f64, to: f64, lerp_duration: f64, lerp_progress: i64) -> f64 {
        let progress = (lerp_duration - lerp_progress as f64) / lerp_duration;
        if progress < 1.0 {
            from + progress * (to - from)
        } else {
            to
        }
    }
}

pub struct Worldborder {
    pub center_x: f64,
    pub center_z: f64,
    pub damage_per_block: f64,
    pub safe_zone: f64,
    pub warning_time: i32,
    pub warning_blocks: i32,
    pub absolute_max_size: i32,
    extent: BorderExtent,
}

impl Worldborder {
    /// Vanilla `WorldBorder.applyInitialSettings`.
    #[must_use]
    pub fn new(settings: &WorldBorderData) -> Self {
        let extent = if settings.lerp_time > 0 {
            BorderExtent::lerp(settings.size, settings.lerp_target, settings.lerp_time)
        } else {
            BorderExtent::Static {
                size: settings.size,
            }
        };
        Self {
            center_x: settings.center_x,
            center_z: settings.center_z,
            damage_per_block: settings.damage_per_block,
            safe_zone: settings.safe_zone,
            warning_time: settings.warning_time,
            warning_blocks: settings.warning_blocks,
            absolute_max_size: DEFAULT_ABSOLUTE_MAX_SIZE,
            extent,
        }
    }

    /// Vanilla `WorldBorder.applyInitialSettings` with `Settings.DEFAULT`.
    pub fn reset(&mut self, world: &World) {
        let settings = WorldBorderData::default();
        self.set_center(world, settings.center_x, settings.center_z);
        self.damage_per_block = settings.damage_per_block;
        self.safe_zone = settings.safe_zone;
        self.set_warning_blocks(world, settings.warning_blocks);
        self.set_warning_time(world, settings.warning_time);
        self.set_size(world, settings.size);
    }

    /// Vanilla `WorldBorder.Settings(WorldBorder)`.
    #[must_use]
    pub const fn settings(&self) -> WorldBorderData {
        WorldBorderData {
            center_x: self.center_x,
            center_z: self.center_z,
            damage_per_block: self.damage_per_block,
            safe_zone: self.safe_zone,
            warning_blocks: self.warning_blocks,
            warning_time: self.warning_time,
            size: self.size(),
            lerp_time: self.lerp_time(),
            lerp_target: self.lerp_target(),
        }
    }

    #[must_use]
    pub const fn size(&self) -> f64 {
        match self.extent {
            BorderExtent::Static { size } | BorderExtent::Moving { size, .. } => size,
        }
    }

    #[must_use]
    pub const fn lerp_time(&self) -> i64 {
        match self.extent {
            BorderExtent::Static { .. } => 0,
            BorderExtent::Moving { lerp_progress, .. } => lerp_progress,
        }
    }

    #[must_use]
    pub const fn lerp_target(&self) -> f64 {
        match self.extent {
            BorderExtent::Static { size } => size,
            BorderExtent::Moving { to, .. } => to,
        }
    }

    /// The size behind `getMinX(0.0F)`: a moving border's bounds lag one tick behind its size.
    const fn bounds_size(&self) -> f64 {
        match self.extent {
            BorderExtent::Static { size } => size,
            BorderExtent::Moving { previous_size, .. } => previous_size,
        }
    }

    fn clamp_bound(&self, value: f64) -> f64 {
        // Vanilla `Mth.clamp`, which does not panic on a negative maximum
        let max = f64::from(self.absolute_max_size);
        if value < -max { -max } else { value.min(max) }
    }

    #[must_use]
    pub fn min_x(&self) -> f64 {
        self.clamp_bound(self.center_x - self.bounds_size() / 2.0)
    }

    #[must_use]
    pub fn max_x(&self) -> f64 {
        self.clamp_bound(self.center_x + self.bounds_size() / 2.0)
    }

    #[must_use]
    pub fn min_z(&self) -> f64 {
        self.clamp_bound(self.center_z - self.bounds_size() / 2.0)
    }

    #[must_use]
    pub fn max_z(&self) -> f64 {
        self.clamp_bound(self.center_z + self.bounds_size() / 2.0)
    }

    /// Vanilla `WorldBorder.tick`.
    pub fn tick(&mut self) {
        if let BorderExtent::Moving {
            from,
            to,
            lerp_duration,
            lerp_progress,
            size,
            previous_size,
        } = &mut self.extent
        {
            *lerp_progress -= 1;
            *previous_size = *size;
            *size = BorderExtent::calculate_size(*from, *to, *lerp_duration, *lerp_progress);
            if *lerp_progress <= 0 {
                self.extent = BorderExtent::Static { size: *to };
            }
        }
    }

    /// Vanilla `ClientboundInitializeBorderPacket`, sent by `PlayerList.sendLevelInfo`.
    pub fn init_client(&self, client: &JavaClient) {
        if let Ok(data) = client.serialize_packet(&CInitializeWorldBorder::new(
            self.center_x,
            self.center_z,
            self.size(),
            self.lerp_target(),
            self.lerp_time().into(),
            self.absolute_max_size.into(),
            self.warning_blocks.into(),
            self.warning_time.into(),
        )) {
            client.try_enqueue_packet(data);
        }
    }

    pub fn set_center(&mut self, world: &World, x: f64, z: f64) {
        self.center_x = x;
        self.center_z = z;
        world.broadcast_packet_all(&CSetBorderCenter::new(x, z));
    }

    pub fn set_size(&mut self, world: &World, size: f64) {
        self.extent = BorderExtent::Static { size };
        world.broadcast_packet_all(&CSetBorderSize::new(size));
    }

    pub fn lerp_size_between(&mut self, world: &World, from: f64, to: f64, ticks: i64) {
        self.extent = BorderExtent::lerp(from, to, ticks);
        world.broadcast_packet_all(&CSetBorderLerpSize::new(
            self.size(),
            self.lerp_target(),
            self.lerp_time().into(),
        ));
    }

    pub fn set_warning_time(&mut self, world: &World, warning_time: i32) {
        self.warning_time = warning_time;
        world.broadcast_packet_all(&CSetBorderWarningDelay::new(warning_time.into()));
    }

    pub fn set_warning_blocks(&mut self, world: &World, warning_blocks: i32) {
        self.warning_blocks = warning_blocks;
        world.broadcast_packet_all(&CSetBorderWarningDistance::new(warning_blocks.into()));
    }

    #[must_use]
    pub fn get_distance_to_border(&self, x: f64, z: f64) -> f64 {
        let from_north = z - self.min_z();
        let from_south = self.max_z() - z;
        let from_west = x - self.min_x();
        let from_east = self.max_x() - x;
        from_west.min(from_east).min(from_north).min(from_south)
    }

    /// Vanilla `WorldBorder.clampVec3ToBound`.
    #[must_use]
    pub fn clamp_to_bounds(&self, position: Vector3<f64>) -> Vector3<f64> {
        let (x, z) = self.clamp_to_bound(position.x, position.z);
        Vector3::new(x, position.y, z)
    }

    #[must_use]
    pub fn is_within_bounds(&self, x: f64, z: f64, margin: f64) -> bool {
        x >= self.min_x() - margin
            && x < self.max_x() + margin
            && z >= self.min_z() - margin
            && z < self.max_z() + margin
    }

    #[must_use]
    pub fn is_inside_close_to_border(&self, x: f64, z: f64, bounding_box: &BoundingBox) -> bool {
        let size = (bounding_box.max.x - bounding_box.min.x)
            .abs()
            .max((bounding_box.max.z - bounding_box.min.z).abs())
            .max(1.0);
        self.get_distance_to_border(x, z) < size * 2.0 && self.is_within_bounds(x, z, size)
    }

    /// Vanilla `CollisionGetter.borderCollision` and `WorldBorder.getCollisionShape`.
    #[must_use]
    pub fn border_collision(
        &self,
        entity: &Entity,
        bounding_box: &BoundingBox,
    ) -> Option<[BoundingBox; 4]> {
        let pos = entity.pos.load();
        if !self.is_inside_close_to_border(pos.x, pos.z, bounding_box) {
            return None;
        }
        let (min_x, max_x) = (self.min_x().floor(), self.max_x().ceil());
        let (min_z, max_z) = (self.min_z().floor(), self.max_z().ceil());
        let inf = f64::INFINITY;
        Some([
            BoundingBox::new(
                Vector3::new(-inf, -inf, -inf),
                Vector3::new(min_x, inf, inf),
            ),
            BoundingBox::new(Vector3::new(max_x, -inf, -inf), Vector3::new(inf, inf, inf)),
            BoundingBox::new(
                Vector3::new(min_x, -inf, -inf),
                Vector3::new(max_x, inf, min_z),
            ),
            BoundingBox::new(
                Vector3::new(min_x, -inf, max_z),
                Vector3::new(max_x, inf, inf),
            ),
        ])
    }

    #[must_use]
    pub fn collision_shape_contains(&self, bounding_box: &BoundingBox) -> bool {
        bounding_box.min.x >= self.min_x().floor()
            && bounding_box.max.x <= self.max_x().ceil()
            && bounding_box.min.z >= self.min_z().floor()
            && bounding_box.max.z <= self.max_z().ceil()
    }

    #[must_use]
    pub fn contains(&self, x: f64, z: f64) -> bool {
        self.is_within_bounds(x, z, 0.0)
    }

    #[must_use]
    pub fn no_border_collision(&self, x: f64, z: f64, bounding_box: &BoundingBox) -> bool {
        !self.is_inside_close_to_border(x, z, bounding_box)
            || self.collision_shape_contains(bounding_box)
    }

    /// Vanilla `WorldBorder.isWithinBounds(AABB)`: checks half-open `[min, max)` border bounds.
    #[must_use]
    pub fn is_within_bounds_aabb(&self, bounding_box: &BoundingBox) -> bool {
        let inset = f64::from(1.0e-5f32);
        self.is_within_bounds(bounding_box.min.x, bounding_box.min.z, 0.0)
            && self.is_within_bounds(bounding_box.max.x - inset, bounding_box.max.z - inset, 0.0)
    }

    /// Vanilla `WorldBorder.isWithinBounds(BlockPos)`.
    #[must_use]
    pub fn contains_block(&self, x: i32, z: i32) -> bool {
        self.contains(f64::from(x), f64::from(z))
    }

    /// Vanilla `WorldBorder.clampToBounds(BlockPos)`.
    #[must_use]
    pub fn contains_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        let min_x = f64::from(chunk_x << 4);
        let min_z = f64::from(chunk_z << 4);
        let max_x = f64::from((chunk_x << 4) + 15);
        let max_z = f64::from((chunk_z << 4) + 15);
        self.contains(min_x, min_z) && self.contains(max_x, max_z)
    }

    #[must_use]
    pub fn clamp_block(&self, x: i32, z: i32) -> (i32, i32) {
        let (x, z) = self.clamp_to_bound(f64::from(x), f64::from(z));
        (x.floor() as i32, z.floor() as i32)
    }

    /// Vanilla `WorldBorder.clampVec3ToBound` on the horizontal axes.
    #[must_use]
    pub fn clamp_to_bound(&self, x: f64, z: f64) -> (f64, f64) {
        // Vanilla `Mth.clamp`: an inverted range yields `max`, it does not panic.
        let clamp = |value: f64, min: f64, max: f64| if value < min { min } else { value.min(max) };
        let margin = f64::from(1.0E-5f32);
        (
            clamp(x, self.min_x(), self.max_x() - margin),
            clamp(z, self.min_z(), self.max_z() - margin),
        )
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_util::math::boundingbox::BoundingBox;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::world_info::data_files::WorldBorderData;

    use super::Worldborder;

    fn border(center: f64, size: f64) -> Worldborder {
        Worldborder::new(&WorldBorderData {
            center_x: center,
            center_z: center,
            size,
            ..WorldBorderData::default()
        })
    }

    #[test]
    fn a_zero_width_border_contains_no_block() {
        let border = border(0.0, 0.0);

        assert!(
            (-32..=32).all(|x| (-32..=32).all(|z| !border.contains_block(x, z))),
            "a zero-width border should contain no block in the portal search area"
        );
    }

    /// Vanilla `Mth.clamp` returns `max` for an inverted range.
    #[test]
    fn clamp_block_handles_a_zero_width_border() {
        let border = border(0.0, 0.0);

        assert_eq!(border.clamp_block(0, 0), (-1, -1));
        assert_eq!(border.clamp_block(100, -100), (-1, 0));
    }

    #[test]
    fn clamp_block_handles_a_border_narrower_than_one_block() {
        let border = border(0.5, 0.5);

        assert_eq!(border.clamp_block(100, -100), (0, 0));
    }

    #[test]
    fn clamp_block_still_clamps_a_normal_border() {
        let border = border(0.0, 10.0);

        assert_eq!(border.clamp_block(100, 100), (4, 4));
        assert_eq!(border.clamp_block(-100, -100), (-5, -5));
        assert_eq!(border.clamp_block(2, -3), (2, -3));
    }

    #[test]
    fn is_within_bounds_aabb_checks_unrounded_border_edges() {
        let border = border(0.0, 3.0);
        let inside = BoundingBox::new(Vector3::new(-1.5, 0.0, -1.5), Vector3::new(1.5, 2.0, 1.5));
        let crossing_max =
            BoundingBox::new(Vector3::new(1.0, 0.0, 0.0), Vector3::new(1.51, 2.0, 1.0));
        let outside_min =
            BoundingBox::new(Vector3::new(-1.51, 0.0, 0.0), Vector3::new(0.0, 2.0, 1.0));

        assert!(border.is_within_bounds_aabb(&inside));
        assert!(!border.is_within_bounds_aabb(&crossing_max));
        assert!(!border.is_within_bounds_aabb(&outside_min));
    }

    /// Vanilla `MovingBorderExtent.update`.
    #[test]
    fn moving_border_lerps_per_tick() {
        let mut border = border(0.0, 100.0);
        border.extent = super::BorderExtent::lerp(100.0, 50.0, 4);

        border.tick();
        assert_eq!((border.size(), border.lerp_time()), (87.5, 3));
        assert_eq!(border.max_x(), 50.0);
        border.tick();
        assert_eq!((border.size(), border.max_x()), (75.0, 43.75));
        border.tick();
        border.tick();
        assert_eq!(
            (border.size(), border.lerp_time(), border.max_x()),
            (50.0, 0, 25.0)
        );
    }

    #[test]
    fn bounds_clamp_to_the_absolute_max_size() {
        let border = border(0.0, super::MAX_SIZE);

        assert_eq!(border.max_x(), 29_999_984.0);
        assert_eq!(border.min_z(), -29_999_984.0);
    }

    #[test]
    fn contains_chunk_matches_chunk_edges() {
        let border = border(0.0, 32.0); // [-16.0, 16.0): chunks (-1..=0, -1..=0)
        assert!(border.contains_chunk(0, 0));
        assert!(border.contains_chunk(-1, -1));
        assert!(!border.contains_chunk(1, 0));
        assert!(!border.contains_chunk(-2, 0));

        let border = self::border(0.0, 200.0); // [-100, 100)
        assert!(border.contains_chunk(5, -6));
        assert!(!border.contains_chunk(6, 0)); // X = 96..=111
        assert!(!border.contains_chunk(0, -7)); // Z = -112..=-97
    }
}
