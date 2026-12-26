//! A room as the list on Infinity carries it. The SDK takes a name, players and places, whether the room is hidden, and
//! up to 200 bytes of the game's own: the mode, the room's number, its flags, and what else the game says about it,
//! deflated.

use fod_plugin::rooms::Room;
pub use infinity::listing::DATA;

/// The shape of what is carried.
const FORM: u8 = 1;
/// What stands before the deflated rest.
const HEAD: usize = 14;
/// The longest rest taken from a listing: the game's own limit is lower.
const REST: usize = 16 * 1024;

/// The game's modes.
pub const CLASSIC: u8 = 0;
pub const UNITED_OFFENSIVE: u8 = 1;

/// What others are told of a room, beside its owner's name and its places. It may be longer than [`DATA`].
pub fn describe(room: &Room, mode: u8) -> Vec<u8> {
    let mut d = vec![FORM, mode];
    d.extend(room.id.to_be_bytes());
    d.extend(room.flags.to_be_bytes());
    d.extend(miniz_oxide::deflate::compress_to_vec(&room.rest, 10));
    d
}

/// What a listing says: the mode, and a room that has no name and no places yet. None: it is not one of this game's.
pub fn read(data: &[u8]) -> Option<(u8, Room)> {
    let (head, rest) = data.split_first_chunk::<HEAD>()?;
    let [FORM, mode, numbers @ ..] = head else { return None };
    let (id, flags) = numbers.split_first_chunk::<8>()?;
    let rest = miniz_oxide::inflate::decompress_to_vec_with_limit(rest, REST).ok()?;
    let (id, flags) = (u64::from_be_bytes(*id), u32::from_be_bytes(flags.try_into().ok()?));
    Some((*mode, Room { id, flags, rest, ..Room::default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_room_goes_through_a_listing() {
        // As the game writes them: short texts in places much longer than they are.
        let mut rest = vec![0; 600];
        rest[..18].copy_from_slice(b"mp_carentan\0dm\0Ann");
        rest[300..305].copy_from_slice(b"\x01\x02\x03\x04\x05");
        let room = Room { id: 0x0123_4567_89AB_CDEF, owner: "Ann".into(), players: 3, max: 16, flags: 5, rest };
        let d = describe(&room, UNITED_OFFENSIVE);
        assert!(d.len() <= DATA, "{}", d.len());
        let (mode, back) = read(&d).expect("read");
        assert_eq!((mode, back.id, back.flags, &back.rest), (UNITED_OFFENSIVE, room.id, 5, &room.rest));
    }

    #[test]
    fn what_is_not_ours_is_not_read() {
        let d = describe(&Room { rest: vec![7; 10], ..Room::default() }, CLASSIC);
        assert!(read(&d).is_some());
        assert!(read(&d[..HEAD]).is_none(), "cut short");
        assert!(read(&[]).is_none());
        let mut other = d.clone();
        other[0] = 9;
        assert!(read(&other).is_none(), "another shape");
        // A little that becomes a lot.
        let bomb = describe(&Room { rest: vec![0; REST + 1], ..Room::default() }, CLASSIC);
        assert!(bomb.len() < DATA && read(&bomb).is_none());
    }
}
