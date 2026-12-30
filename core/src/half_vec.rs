use crate::{Vec2, Vec3, Vec4};
use bevy_math::vec4;
use bytemuck::{Pod, Zeroable};
use half::f16;
use std::fmt::{Debug, Formatter};

//
// =========================== VEC2
//

#[repr(C, align(4))]
#[derive(Zeroable, Pod)]
pub struct HalfVec2 {
    pub x: f16,
    pub y: f16,
}

impl HalfVec2 {
    pub fn new(x: f16, y: f16) -> Self {
        Self { x, y }
    }
    pub fn new_from_f32(x: f32, y: f32) -> Self {
        Self {
            x: f16::from_f32(x),
            y: f16::from_f32(y),
        }
    }
}

impl std::ops::Add<HalfVec2> for HalfVec2 {
    type Output = HalfVec2;

    fn add(self, rhs: HalfVec2) -> Self::Output {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

impl std::ops::Sub<HalfVec2> for HalfVec2 {
    type Output = HalfVec2;

    fn sub(self, rhs: HalfVec2) -> Self::Output {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

impl std::ops::Mul<f32> for HalfVec2 {
    type Output = HalfVec2;

    fn mul(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x * rhs_f16,
            y: self.y * rhs_f16,
        }
    }
}

impl std::ops::Mul<HalfVec2> for f32 {
    type Output = HalfVec2;

    fn mul(self, rhs: HalfVec2) -> Self::Output {
        let self_f16 = f16::from_f32(self);
        HalfVec2 {
            x: self_f16 * rhs.x,
            y: self_f16 * rhs.y,
        }
    }
}

impl std::ops::Mul<Vec2> for HalfVec2 {
    type Output = HalfVec2;

    fn mul(self, rhs: Vec2) -> Self::Output {
        HalfVec2 {
            x: self.x * f16::from_f32(rhs.x),
            y: self.y * f16::from_f32(rhs.y),
        }
    }
}

impl std::ops::Mul<HalfVec2> for Vec2 {
    type Output = Vec2;

    fn mul(self, rhs: HalfVec2) -> Self::Output {
        Vec2 {
            x: self.x * rhs.x.to_f32(),
            y: self.y * rhs.y.to_f32(),
        }
    }
}

impl std::ops::Mul<HalfVec2> for HalfVec2 {
    type Output = HalfVec2;

    fn mul(self, rhs: HalfVec2) -> Self::Output {
        HalfVec2 {
            x: self.x * rhs.x,
            y: self.y * rhs.y,
        }
    }
}

impl std::ops::Mul<f16> for HalfVec2 {
    type Output = HalfVec2;

    fn mul(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x * rhs,
            y: self.y * rhs,
        }
    }
}

impl std::ops::Mul<HalfVec2> for f16 {
    type Output = HalfVec2;

    fn mul(self, rhs: HalfVec2) -> Self::Output {
        HalfVec2 {
            x: self * rhs.x,
            y: self * rhs.y,
        }
    }
}

impl Clone for HalfVec2 {
    fn clone(&self) -> Self {
        Self {
            x: self.x,
            y: self.y,
        }
    }
}

impl std::ops::Div<f32> for HalfVec2 {
    type Output = HalfVec2;

    fn div(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x / rhs_f16,
            y: self.y / rhs_f16,
        }
    }
}

impl std::ops::Div<f16> for HalfVec2 {
    type Output = HalfVec2;

    fn div(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x / rhs,
            y: self.y / rhs,
        }
    }
}

impl Copy for HalfVec2 {}

impl Debug for HalfVec2 {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!(
            "HalfVec2({:?}, {:?})",
            self.x, self.y,
        ))
    }
}

//
// =========================== VEC3
//

#[repr(C)]
#[derive(Zeroable, Pod)]
pub struct HalfVec3 {
    pub x: f16,
    pub y: f16,
    pub z: f16,
}

impl HalfVec3 {
    pub fn new(x: f16, y: f16, z: f16) -> Self {
        Self { x, y, z }
    }
    pub fn new_from_f32(x: f32, y: f32, z: f32) -> Self {
        Self {
            x: f16::from_f32(x),
            y: f16::from_f32(y),
            z: f16::from_f32(z),
        }
    }
}

impl std::ops::Add<HalfVec3> for HalfVec3 {
    type Output = HalfVec3;

    fn add(self, rhs: HalfVec3) -> Self::Output {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
            z: self.z + rhs.z,
        }
    }
}

impl std::ops::Sub<HalfVec3> for HalfVec3 {
    type Output = HalfVec3;

    fn sub(self, rhs: HalfVec3) -> Self::Output {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
            z: self.z - rhs.z,
        }
    }
}

impl std::ops::Mul<f32> for HalfVec3 {
    type Output = HalfVec3;

    fn mul(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x * rhs_f16,
            y: self.y * rhs_f16,
            z: self.z * rhs_f16,
        }
    }
}

impl std::ops::Mul<HalfVec3> for f32 {
    type Output = HalfVec3;

    fn mul(self, rhs: HalfVec3) -> Self::Output {
        let self_f16 = f16::from_f32(self);
        HalfVec3 {
            x: self_f16 * rhs.x,
            y: self_f16 * rhs.y,
            z: self_f16 * rhs.z,
        }
    }
}

impl std::ops::Mul<Vec3> for HalfVec3 {
    type Output = HalfVec3;

    fn mul(self, rhs: Vec3) -> Self::Output {
        HalfVec3 {
            x: self.x * f16::from_f32(rhs.x),
            y: self.y * f16::from_f32(rhs.y),
            z: self.z * f16::from_f32(rhs.z),
        }
    }
}

impl std::ops::Mul<HalfVec3> for Vec3 {
    type Output = Vec3;

    fn mul(self, rhs: HalfVec3) -> Self::Output {
        Vec3 {
            x: self.x * rhs.x.to_f32(),
            y: self.y * rhs.y.to_f32(),
            z: self.z * rhs.z.to_f32(),
        }
    }
}

impl std::ops::Mul<HalfVec3> for HalfVec3 {
    type Output = HalfVec3;

    fn mul(self, rhs: HalfVec3) -> Self::Output {
        HalfVec3 {
            x: self.x * rhs.x,
            y: self.y * rhs.y,
            z: self.z * rhs.z,
        }
    }
}

impl std::ops::Mul<f16> for HalfVec3 {
    type Output = HalfVec3;

    fn mul(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x * rhs,
            y: self.y * rhs,
            z: self.z * rhs,
        }
    }
}

impl std::ops::Mul<HalfVec3> for f16 {
    type Output = HalfVec3;

    fn mul(self, rhs: HalfVec3) -> Self::Output {
        HalfVec3 {
            x: self * rhs.x,
            y: self * rhs.y,
            z: self * rhs.z,
        }
    }
}

impl Clone for HalfVec3 {
    fn clone(&self) -> Self {
        Self {
            x: self.x,
            y: self.y,
            z: self.z,
        }
    }
}

impl std::ops::Div<f32> for HalfVec3 {
    type Output = HalfVec3;

    fn div(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x / rhs_f16,
            y: self.y / rhs_f16,
            z: self.z / rhs_f16,
        }
    }
}

impl std::ops::Div<f16> for HalfVec3 {
    type Output = HalfVec3;

    fn div(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x / rhs,
            y: self.y / rhs,
            z: self.z / rhs,
        }
    }
}

impl Copy for HalfVec3 {}

impl Debug for HalfVec3 {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!(
            "HalfVec3({:?}, {:?}, {:?})",
            self.x, self.y, self.z
        ))
    }
}

impl From<HalfVec3A> for HalfVec3 {
    fn from(other: HalfVec3A) -> HalfVec3 {
        HalfVec3 {
            x: other.x,
            y: other.y,
            z: other.z,
        }
    }
}

//
// =========================== VEC3A
//

#[repr(C, align(4))]
#[derive(Zeroable, Pod)]
pub struct HalfVec3A {
    pub x: f16,
    pub y: f16,
    pub z: f16,
    pub _padding: u16,
}

impl HalfVec3A {
    pub fn new(x: f16, y: f16, z: f16) -> Self {
        Self { x, y, z, _padding: 0 }
    }
    pub fn new_from_f32(x: f32, y: f32, z: f32) -> Self {
        Self {
            x: f16::from_f32(x),
            y: f16::from_f32(y),
            z: f16::from_f32(z),
            _padding: 0,
        }
    }
}

impl std::ops::Add<HalfVec3A> for HalfVec3A {
    type Output = HalfVec3A;

    fn add(self, rhs: HalfVec3A) -> Self::Output {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
            z: self.z + rhs.z,
            _padding: 0,
        }
    }
}

impl std::ops::Sub<HalfVec3A> for HalfVec3A {
    type Output = HalfVec3A;

    fn sub(self, rhs: HalfVec3A) -> Self::Output {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
            z: self.z - rhs.z,
            _padding: 0
        }
    }
}

impl std::ops::Mul<f32> for HalfVec3A {
    type Output = HalfVec3A;

    fn mul(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x * rhs_f16,
            y: self.y * rhs_f16,
            z: self.z * rhs_f16,
            _padding: 0,
        }
    }
}

impl std::ops::Mul<HalfVec3A> for f32 {
    type Output = HalfVec3A;

    fn mul(self, rhs: HalfVec3A) -> Self::Output {
        let self_f16 = f16::from_f32(self);
        HalfVec3A {
            x: self_f16 * rhs.x,
            y: self_f16 * rhs.y,
            z: self_f16 * rhs.z,
            _padding: 0,
        }
    }
}

impl std::ops::Mul<Vec3> for HalfVec3A {
    type Output = HalfVec3A;

    fn mul(self, rhs: Vec3) -> Self::Output {
        HalfVec3A {
            x: self.x * f16::from_f32(rhs.x),
            y: self.y * f16::from_f32(rhs.y),
            z: self.z * f16::from_f32(rhs.z),
            _padding: 0,
        }
    }
}

impl std::ops::Mul<HalfVec3A> for Vec3 {
    type Output = Vec3;

    fn mul(self, rhs: HalfVec3A) -> Self::Output {
        Vec3 {
            x: self.x * rhs.x.to_f32(),
            y: self.y * rhs.y.to_f32(),
            z: self.z * rhs.z.to_f32(),
        }
    }
}

impl std::ops::Mul<HalfVec3A> for HalfVec3A {
    type Output = HalfVec3A;

    fn mul(self, rhs: HalfVec3A) -> Self::Output {
        HalfVec3A {
            x: self.x * rhs.x,
            y: self.y * rhs.y,
            z: self.z * rhs.z,
            _padding: 0,
        }
    }
}

impl std::ops::Mul<f16> for HalfVec3A {
    type Output = HalfVec3A;

    fn mul(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x * rhs,
            y: self.y * rhs,
            z: self.z * rhs,
            _padding: 0,
        }
    }
}

impl std::ops::Mul<HalfVec3A> for f16 {
    type Output = HalfVec3A;

    fn mul(self, rhs: HalfVec3A) -> Self::Output {
        HalfVec3A {
            x: self * rhs.x,
            y: self * rhs.y,
            z: self * rhs.z,
            _padding: 0,
        }
    }
}

impl Clone for HalfVec3A {
    fn clone(&self) -> Self {
        Self {
            x: self.x,
            y: self.y,
            z: self.z,
            _padding: 0,
        }
    }
}

impl std::ops::Div<f32> for HalfVec3A {
    type Output = HalfVec3A;

    fn div(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x / rhs_f16,
            y: self.y / rhs_f16,
            z: self.z / rhs_f16,
            _padding: 0,
        }
    }
}

impl std::ops::Div<f16> for HalfVec3A {
    type Output = HalfVec3A;

    fn div(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x / rhs,
            y: self.y / rhs,
            z: self.z / rhs,
            _padding: 0,
        }
    }
}

impl Copy for HalfVec3A {}

impl Debug for HalfVec3A {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!(
            "HalfVec3A({:?}, {:?}, {:?})",
            self.x, self.y, self.z
        ))
    }
}

impl From<HalfVec3> for HalfVec3A {
    fn from(other: HalfVec3) -> HalfVec3A {
        HalfVec3A {
            x: other.x,
            y: other.y,
            z: other.z,
            _padding: 0,
        }
    }
}

//
// =========================== VEC4
//

#[repr(C, align(4))]
#[derive(Zeroable, Pod)]
pub struct HalfVec4 {
    pub x: f16,
    pub y: f16,
    pub z: f16,
    pub w: f16,
}

impl HalfVec4 {
    pub fn new(x: f16, y: f16, z: f16, w: f16) -> Self {
        Self { x, y, z, w }
    }
    pub fn new_from_f32(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self {
            x: f16::from_f32(x),
            y: f16::from_f32(y),
            z: f16::from_f32(z),
            w: f16::from_f32(w),
        }
    }
}

impl std::ops::Add<HalfVec4> for HalfVec4 {
    type Output = HalfVec4;

    fn add(self, rhs: HalfVec4) -> Self::Output {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
            z: self.z + rhs.z,
            w: self.w + rhs.w,
        }
    }
}

impl std::ops::Sub<HalfVec4> for HalfVec4 {
    type Output = HalfVec4;

    fn sub(self, rhs: HalfVec4) -> Self::Output {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
            z: self.z - rhs.z,
            w: self.w - rhs.w,
        }
    }
}

impl std::ops::Mul<f32> for HalfVec4 {
    type Output = HalfVec4;

    fn mul(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x * rhs_f16,
            y: self.y * rhs_f16,
            z: self.z * rhs_f16,
            w: self.w * rhs_f16,
        }
    }
}

impl std::ops::Mul<HalfVec4> for f32 {
    type Output = HalfVec4;

    fn mul(self, rhs: HalfVec4) -> Self::Output {
        let self_f16 = f16::from_f32(self);
        HalfVec4 {
            x: self_f16 * rhs.x,
            y: self_f16 * rhs.y,
            z: self_f16 * rhs.z,
            w: self_f16 * rhs.w,
        }
    }
}

impl std::ops::Mul<Vec4> for HalfVec4 {
    type Output = HalfVec4;

    fn mul(self, rhs: Vec4) -> Self::Output {
        HalfVec4 {
            x: self.x * f16::from_f32(rhs.x),
            y: self.y * f16::from_f32(rhs.y),
            z: self.z * f16::from_f32(rhs.z),
            w: self.w * f16::from_f32(rhs.w),
        }
    }
}

impl std::ops::Mul<HalfVec4> for Vec4 {
    type Output = Vec4;

    fn mul(self, rhs: HalfVec4) -> Self::Output {
        vec4(
            self.x * rhs.x.to_f32(),
            self.y * rhs.y.to_f32(),
            self.z * rhs.z.to_f32(),
            self.w * rhs.w.to_f32(),
        )
    }
}

impl std::ops::Mul<HalfVec4> for HalfVec4 {
    type Output = HalfVec4;

    fn mul(self, rhs: HalfVec4) -> Self::Output {
        HalfVec4 {
            x: self.x * rhs.x,
            y: self.y * rhs.y,
            z: self.z * rhs.z,
            w: self.w * rhs.w,
        }
    }
}

impl std::ops::Mul<f16> for HalfVec4 {
    type Output = HalfVec4;

    fn mul(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x * rhs,
            y: self.y * rhs,
            z: self.z * rhs,
            w: self.w * rhs,
        }
    }
}

impl std::ops::Mul<HalfVec4> for f16 {
    type Output = HalfVec4;

    fn mul(self, rhs: HalfVec4) -> Self::Output {
        HalfVec4 {
            x: self * rhs.x,
            y: self * rhs.y,
            z: self * rhs.z,
            w: self * rhs.w,
        }
    }
}

impl Clone for HalfVec4 {
    fn clone(&self) -> Self {
        Self {
            x: self.x,
            y: self.y,
            z: self.z,
            w: self.w,
        }
    }
}

impl std::ops::Div<f32> for HalfVec4 {
    type Output = HalfVec4;

    fn div(self, rhs: f32) -> Self::Output {
        let rhs_f16 = f16::from_f32(rhs);
        Self {
            x: self.x / rhs_f16,
            y: self.y / rhs_f16,
            z: self.z / rhs_f16,
            w: self.w / rhs_f16,
        }
    }
}

impl std::ops::Div<f16> for HalfVec4 {
    type Output = HalfVec4;

    fn div(self, rhs: f16) -> Self::Output {
        Self {
            x: self.x / rhs,
            y: self.y / rhs,
            z: self.z / rhs,
            w: self.w / rhs,
        }
    }
}

impl Copy for HalfVec4 {}

impl Debug for HalfVec4 {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!(
            "HalfVec4({:?}, {:?}, {:?}, {:?})",
            self.x, self.y, self.z, self.w
        ))
    }
}