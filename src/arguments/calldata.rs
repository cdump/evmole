use super::Label;
use crate::evm::{U256, VAL_4, VAL_131072, calldata::CallData, element::Element};
use std::error;

pub(super) struct CallDataImpl {
    pub selector: [u8; 4],
    pub exact_size: Option<u32>,
}

impl CallDataImpl {
    pub fn is_argument_offset(&self, offset: u32) -> bool {
        // Disregard reads near the end of the large sample (trusted forwarders).
        (4..self.exact_size.unwrap_or(131072 - 1024)).contains(&offset)
    }
}

impl CallData<Label> for CallDataImpl {
    fn load32(&self, offset: U256) -> Element<Label> {
        let mut data = [0; 32];
        if offset < VAL_4 {
            let off = usize::try_from(offset).expect("len checked");
            data[..4 - off].copy_from_slice(&self.selector[off..]);
        }
        Element {
            data,
            label: Some(Label::CallData),
        }
    }

    fn load(
        &self,
        offset: U256,
        size: U256,
    ) -> Result<(Vec<u8>, Option<Label>), Box<dyn error::Error>> {
        let sz = u16::try_from(size)?;
        if sz > 512 {
            return Err("unsupported size".into());
        }
        let mut data = vec![0; sz as usize];
        if offset < VAL_4 {
            let off = usize::try_from(offset).expect("len checked");
            let nlen = std::cmp::min(data.len(), 4 - off);
            data[..nlen].copy_from_slice(&self.selector[off..off + nlen]);
        }
        Ok((data, Some(Label::CallData)))
    }

    fn selector(&self) -> [u8; 4] {
        self.selector
    }

    fn len(&self) -> U256 {
        self.exact_size.map_or(VAL_131072, U256::from)
    }
}
