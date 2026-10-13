//! Starfruit's Nintendo 64 core (n64brew, the NEC VR4300 manual; see docs/CLEAN-ROOM.md).
//!
//! M0 in progress: the cartridge loader (`cart`) and the CPU copied from Fig (`cpu`), which is
//! being grown into the VR4300.

pub mod cart;
pub mod cpu;
