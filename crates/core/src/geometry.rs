//! Patient-space (LPS, millimetres) geometry.

use serde::{Deserialize, Serialize};

/// A 3-component vector in patient space (millimetres).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub const fn new(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3 { x, y, z }
    }

    /// Builds a vector from the first three values, e.g. an Image Position Patient.
    pub fn from_slice(values: &[f64]) -> Option<Vec3> {
        match values {
            [x, y, z, ..] => Some(Vec3::new(*x, *y, *z)),
            _ => None,
        }
    }

    pub fn scale(self, k: f64) -> Vec3 {
        Vec3::new(self.x * k, self.y * k, self.z * k)
    }

    pub fn dot(self, o: Vec3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// Unit vector in the same direction; the zero vector is returned unchanged.
    pub fn normalized(self) -> Vec3 {
        let n = self.norm();
        if n == 0.0 { self } else { self.scale(1.0 / n) }
    }
}

impl std::ops::Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl std::ops::Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl std::ops::Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        Vec3::new(-self.x, -self.y, -self.z)
    }
}

/// Geometry of one image frame in patient space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImagePlane {
    /// Centre of the top-left pixel (Image Position Patient).
    pub position: Vec3,
    /// Direction of increasing column index (first triplet of Image Orientation Patient).
    pub row_cosines: Vec3,
    /// Direction of increasing row index (second triplet of Image Orientation Patient).
    pub col_cosines: Vec3,
    /// Distance between adjacent rows (Pixel Spacing\[0\]).
    pub row_spacing: f64,
    /// Distance between adjacent columns (Pixel Spacing\[1\]).
    pub col_spacing: f64,
    pub slice_thickness: Option<f64>,
}

impl ImagePlane {
    pub fn normal(&self) -> Vec3 {
        self.row_cosines.cross(self.col_cosines).normalized()
    }

    pub fn pixel_to_world(&self, col: f64, row: f64) -> Vec3 {
        self.position
            + self.row_cosines.scale(col * self.col_spacing)
            + self.col_cosines.scale(row * self.row_spacing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).norm() < 1e-9
    }

    #[test]
    fn axial_plane_normal_is_plus_z() {
        let plane = ImagePlane {
            position: Vec3::new(0.0, 0.0, 0.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        assert!(close(plane.normal(), Vec3::new(0.0, 0.0, 1.0)));
    }

    #[test]
    fn pixel_to_world_uses_col_then_row_spacing() {
        let plane = ImagePlane {
            position: Vec3::new(-10.0, -20.0, 5.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 0.5,
            col_spacing: 0.8,
            slice_thickness: Some(2.0),
        };
        assert!(close(
            plane.pixel_to_world(2.0, 3.0),
            Vec3::new(-8.4, -18.5, 5.0)
        ));
    }

    #[test]
    fn vec3_from_slice_needs_three_values() {
        assert_eq!(
            Vec3::from_slice(&[1.0, 2.0, 3.0]),
            Some(Vec3::new(1.0, 2.0, 3.0))
        );
        assert_eq!(Vec3::from_slice(&[1.0, 2.0]), None);
        assert!(close(
            Vec3::new(3.0, 0.0, 4.0).normalized(),
            Vec3::new(0.6, 0.0, 0.8)
        ));
    }
}
