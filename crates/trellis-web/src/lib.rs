//! The parts of a web lookup that read what others wrote: addresses, answers of servers, pages.
//!
//! * [`address`]: which addresses may be fetched, out of what the user typed or a server says;
//! * [`public_ip`]: whether an IP address is somewhere on the internet and not in this house;
//! * [`response`]: the head of an HTTP response;
//! * [`page`]: the text of an HTML page.
//!
//! All of it is plain functions from bytes to values, without files, network or dependencies.
//! `trellis-supervisor` decides what is fetched and runs the programs that do it. `trellis-web-text`
//! is [`page`] as a program: a page is the largest and strangest input here, so it is read in a
//! process of its own, in a sandbox that has no network and nowhere to write.

pub mod address;
pub mod page;
pub mod public_ip;
pub mod response;

/// The program that turns a page into text.
pub const TEXT_PROGRAM: &str = "trellis-web-text";
