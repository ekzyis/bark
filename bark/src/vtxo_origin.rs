use std::fmt;
use std::str::FromStr;

const BOARD: &'static str = "Board";
const REFRESH: &'static str = "Refresh";
const ARKOOR: &'static str = "ArkoorReceive";
const CHANGE: &'static str = "Change";
const LIGHTNING: &'static str = "LightningReceive";

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]

pub enum VtxoOrigin {
    Board,
    Refresh,
    ArkoorReceive,
    Change,
    LightningReceive,
}

impl fmt::Display for VtxoOrigin {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for VtxoOrigin {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            BOARD => Ok(VtxoOrigin::Board),
            REFRESH => Ok(VtxoOrigin::Refresh),
            ARKOOR => Ok(VtxoOrigin::ArkoorReceive),
            CHANGE => Ok(VtxoOrigin::Change),
            LIGHTNING => Ok(VtxoOrigin::LightningReceive),
            _ => bail!("Invalid VtxoOrigin: {}", s),
        }
    }
}

impl VtxoOrigin {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Board => BOARD,
            Self::Refresh => REFRESH,
            Self::ArkoorReceive => ARKOOR,
            Self::Change => CHANGE,
            Self::LightningReceive => LIGHTNING,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn convert_vtxo_origin_and_back() {
        // From str to vtxoorigin
        assert_eq!(VtxoOrigin::from_str(BOARD).unwrap(), VtxoOrigin::Board);
        assert_eq!(VtxoOrigin::from_str(REFRESH).unwrap(), VtxoOrigin::Refresh);
        assert_eq!(
            VtxoOrigin::from_str(ARKOOR).unwrap(),
            VtxoOrigin::ArkoorReceive
        );
        assert_eq!(VtxoOrigin::from_str(CHANGE).unwrap(), VtxoOrigin::Change);
        assert_eq!(
            VtxoOrigin::from_str(LIGHTNING).unwrap(),
            VtxoOrigin::LightningReceive
        );
        // From VtxoOrigin to str
        assert_eq!(VtxoOrigin::Board.as_str(), BOARD);
        assert_eq!(VtxoOrigin::Refresh.as_str(), REFRESH);
        assert_eq!(VtxoOrigin::ArkoorReceive.as_str(), ARKOOR);
        assert_eq!(VtxoOrigin::Change.as_str(), CHANGE);
        assert_eq!(VtxoOrigin::LightningReceive.as_str(), LIGHTNING);
        // If a compiler error occurs,
        // This is a reminder that you should update the test above
        match VtxoOrigin::Change {
            VtxoOrigin::Board => {}
            VtxoOrigin::Refresh => {}
            VtxoOrigin::ArkoorReceive => (),
            VtxoOrigin::Change => (),
            VtxoOrigin::LightningReceive => (),
        }
    }

    #[test]
    fn convert_serialize() {
        let origins = [
            VtxoOrigin::Board,
            VtxoOrigin::Refresh,
            VtxoOrigin::ArkoorReceive,
            VtxoOrigin::Change,
            VtxoOrigin::LightningReceive,
        ];

        assert_eq!(
            serde_json::to_string(&origins).unwrap(),
            serde_json::to_string(&[BOARD, REFRESH, ARKOOR, CHANGE, LIGHTNING]).unwrap(),
        );

        // If a compiler error occurs,
        // This is a reminder that you should update the test above
        match VtxoOrigin::Change {
            VtxoOrigin::Board => {}
            VtxoOrigin::Refresh => {}
            VtxoOrigin::ArkoorReceive => (),
            VtxoOrigin::Change => (),
            VtxoOrigin::LightningReceive => (),
        }
    }
}
