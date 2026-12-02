//! The control board's side of the link to Nebula hashboards (see
//! `nebula-hicd`), without I/O: the frames ([`link`]), a [`session::Session`]
//! per hashboard, and the shares' checks ([`share`]).

#![no_std]

pub mod link;
pub mod session;
pub mod share;
