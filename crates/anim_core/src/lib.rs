pub mod camera;
pub mod clip;
pub mod io;
pub mod mesh;
pub mod skeleton;

pub use camera::OrbitCamera;
pub use clip::{sample_pose, slerp_shortest, Clip, Track};
pub use io::{load_clips_for_skeleton, load_model, LoadError};
pub use mesh::{Material, MeshPrimitive, Model, SkinnedVertex, TextureData};
pub use skeleton::{Bone, Skeleton, Transform};
