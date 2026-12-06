#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VisiblePlace {
    Settings,
    Explorer,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    Network,
    UserProfile,
}

impl VisiblePlace {
    pub const ALL: [Self; 9] = [
        Self::Settings,
        Self::Explorer,
        Self::Documents,
        Self::Downloads,
        Self::Music,
        Self::Pictures,
        Self::Videos,
        Self::Network,
        Self::UserProfile,
    ];

    pub const fn button_id(self) -> &'static str {
        match self {
            Self::Settings => "start-place-settings",
            Self::Explorer => "start-place-explorer",
            Self::Documents => "start-place-documents",
            Self::Downloads => "start-place-downloads",
            Self::Music => "start-place-music",
            Self::Pictures => "start-place-pictures",
            Self::Videos => "start-place-videos",
            Self::Network => "start-place-network",
            Self::UserProfile => "start-place-profile",
        }
    }

    const fn guid_value(self) -> u128 {
        match self {
            Self::Documents => 0x2d34d5ce_fa5a_4543_82f2_22e6eaf7773c,
            Self::Downloads => 0xe367b32f_89de_4355_bfce_61f37b18a937,
            Self::Music => 0xb00b0620_7f51_4c32_aa1e_34cc547f7315,
            Self::Pictures => 0x383f07a0_e80a_4c80_b05a_86db845dbc4d,
            Self::Videos => 0x42b3a5c5_7d86_42f4_80a4_93faca7a88b5,
            Self::Network => 0xfe758144_080d_42ae_8bda_34ed97b66394,
            Self::UserProfile => 0x74bdb04a_f94a_4f68_8bd6_4398071da8bc,
            Self::Explorer => 0x148a24bc_d60c_4289_a080_6ed9bba24882,
            Self::Settings => 0x52730886_51aa_4243_9f7b_2776584659d4,
        }
    }

    fn from_guid_value(value: u128) -> Option<Self> {
        Self::ALL.into_iter().find(|place| place.guid_value() == value)
    }
}

const REGISTRY_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Start";
const REGISTRY_VALUE: &str = "VisiblePlaces";
const GUID_BYTES: usize = 16;

pub fn read() -> Vec<VisiblePlace> {
    let value = windows_registry::CURRENT_USER.open(REGISTRY_KEY).and_then(|key| key.get_value(REGISTRY_VALUE));
    match value {
        Ok(value) if value.ty() == windows_registry::Type::Bytes => decode(&value),
        _ => Vec::new(),
    }
}

fn decode(bytes: &[u8]) -> Vec<VisiblePlace> {
    if bytes.len() % GUID_BYTES != 0 {
        return Vec::new();
    }
    let mut places = Vec::new();
    for guid_bytes in bytes.chunks_exact(GUID_BYTES) {
        let guid_value = u128::from_be_bytes([
            guid_bytes[3],
            guid_bytes[2],
            guid_bytes[1],
            guid_bytes[0],
            guid_bytes[5],
            guid_bytes[4],
            guid_bytes[7],
            guid_bytes[6],
            guid_bytes[8],
            guid_bytes[9],
            guid_bytes[10],
            guid_bytes[11],
            guid_bytes[12],
            guid_bytes[13],
            guid_bytes[14],
            guid_bytes[15],
        ]);
        if let Some(place) = VisiblePlace::from_guid_value(guid_value)
            && !places.contains(&place)
        {
            places.push(place);
        }
    }
    places
}

#[cfg(test)]
mod tests {
    use super::{VisiblePlace, decode};

    fn registry_bytes(place: VisiblePlace) -> [u8; 16] {
        let guid = place.guid_value().to_be_bytes();
        [
            guid[3], guid[2], guid[1], guid[0], guid[5], guid[4], guid[7], guid[6], guid[8], guid[9], guid[10], guid[11], guid[12],
            guid[13], guid[14], guid[15],
        ]
    }

    #[test]
    fn reads_supported_places_in_the_registry_vector_order() {
        let order = [VisiblePlace::Settings, VisiblePlace::Explorer, VisiblePlace::Documents, VisiblePlace::Downloads];
        let bytes: Vec<u8> = order.into_iter().flat_map(registry_bytes).collect();
        assert_eq!(decode(&bytes), order);
    }

    #[test]
    fn reads_every_supported_place_and_skips_unknown_or_duplicate_guids() {
        let mut bytes: Vec<u8> = VisiblePlace::ALL.into_iter().flat_map(registry_bytes).collect();
        bytes.extend_from_slice(&registry_bytes(VisiblePlace::Settings));
        bytes.extend_from_slice(&[0xA5; 16]);
        assert_eq!(decode(&bytes), VisiblePlace::ALL);
    }

    #[test]
    fn an_empty_or_malformed_value_shows_no_places() {
        assert!(decode(&[]).is_empty());
        assert!(decode(&[0; 15]).is_empty());
    }
}
