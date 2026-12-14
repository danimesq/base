//! Bounded parser and resource resolver for the post-fixup runtime FDT.
//!
//! This deliberately keeps hardware-specific provider semantics out of the
//! generic parser. It validates the FDT structure, tracks enabled nodes,
//! resolves phandles and decodes generic bus address/size tuples.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;
const HEADER_SIZE: usize = 40;

#[derive(Debug, Clone)]
pub struct RuntimeNode {
    pub path: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub properties: BTreeMap<String, Vec<u8>>,
    pub enabled: bool,
}

impl RuntimeNode {
    pub fn property(&self, name: &str) -> Option<&[u8]> {
        self.properties.get(name).map(Vec::as_slice)
    }

    pub fn compatible(&self) -> Vec<&str> {
        self.property("compatible")
            .map(decode_string_list)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RegRange {
    pub address: u64,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct ProviderReference {
    pub property: &'static str,
    pub provider_path: String,
    pub arguments: Vec<u32>,
}

#[derive(Debug)]
pub struct RuntimeFdt {
    pub nodes: Vec<RuntimeNode>,
    phandles: BTreeMap<u32, usize>,
}

#[derive(Debug)]
struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ParseError {}

fn error(message: impl Into<String>) -> Box<dyn Error> {
    Box::new(ParseError(message.into()))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, Box<dyn Error>> {
    let bytes = data
        .get(
            offset
                ..offset
                    .checked_add(4)
                    .ok_or_else(|| error("FDT field offset overflow"))?,
        )
        .ok_or_else(|| error("truncated 32-bit FDT field"))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn checked_slice(data: &[u8], start: usize, len: usize) -> Result<&[u8], Box<dyn Error>> {
    let end = start
        .checked_add(len)
        .ok_or_else(|| error("FDT range overflow"))?;
    data.get(start..end)
        .ok_or_else(|| error("FDT block extends beyond input"))
}

fn align4(value: usize) -> Result<usize, Box<dyn Error>> {
    value
        .checked_add(3)
        .map(|v| v & !3)
        .ok_or_else(|| error("FDT alignment overflow"))
}

fn c_string(data: &[u8]) -> Result<&str, Box<dyn Error>> {
    let end = data
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(|| error("unterminated FDT string"))?;
    std::str::from_utf8(&data[..end]).map_err(|_| error("FDT string is not UTF-8"))
}

pub fn decode_string_list(data: &[u8]) -> Vec<&str> {
    data.split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .filter_map(|part| std::str::from_utf8(part).ok())
        .collect()
}

fn cells_value(data: &[u8]) -> Result<u32, Box<dyn Error>> {
    if data.len() != 4 {
        return Err(error("cell-count property must contain exactly one cell"));
    }
    Ok(u32::from_be_bytes([data[0], data[1], data[2], data[3]]))
}

fn read_cells(data: &[u8], cursor: &mut usize, count: u32) -> Result<u64, Box<dyn Error>> {
    if count > 2 {
        return Err(error(
            "64-bit resource decoder supports at most two address cells",
        ));
    }
    let mut value = 0u64;
    for _ in 0..count {
        let cell = read_u32(data, *cursor)?;
        *cursor = (*cursor)
            .checked_add(4)
            .ok_or_else(|| error("cell cursor overflow"))?;
        value = (value << 32) | u64::from(cell);
    }
    Ok(value)
}

impl RuntimeFdt {
    pub fn parse(blob: &[u8]) -> Result<Self, Box<dyn Error>> {
        if blob.len() < HEADER_SIZE || read_u32(blob, 0)? != FDT_MAGIC {
            return Err(error("invalid or truncated FDT header"));
        }

        let total_size = read_u32(blob, 4)? as usize;
        let structure_offset = read_u32(blob, 8)? as usize;
        let strings_offset = read_u32(blob, 12)? as usize;
        let version = read_u32(blob, 20)?;
        let last_compatible_version = read_u32(blob, 24)?;
        let strings_size = read_u32(blob, 32)? as usize;
        let structure_size = read_u32(blob, 36)? as usize;

        if version < 17
            || last_compatible_version > 17
            || total_size > blob.len()
            || total_size < HEADER_SIZE
        {
            return Err(error("unsupported FDT version or invalid total size"));
        }

        let bounded_blob = checked_slice(blob, 0, total_size)?;
        if structure_offset < HEADER_SIZE || strings_offset < HEADER_SIZE {
            return Err(error("FDT blocks overlap the header"));
        }
        let structure_end = structure_offset
            .checked_add(structure_size)
            .ok_or_else(|| error("FDT structure block overflow"))?;
        let strings_end = strings_offset
            .checked_add(strings_size)
            .ok_or_else(|| error("FDT strings block overflow"))?;
        if structure_offset < strings_end && strings_offset < structure_end {
            return Err(error("FDT structure and strings blocks overlap"));
        }
        let structure = checked_slice(bounded_blob, structure_offset, structure_size)?;
        let strings = checked_slice(bounded_blob, strings_offset, strings_size)?;
        let mut nodes: Vec<RuntimeNode> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut cursor = 0usize;
        let mut saw_end = false;

        while cursor < structure.len() {
            let token = read_u32(structure, cursor)?;
            cursor += 4;
            match token {
                FDT_BEGIN_NODE => {
                    let name = c_string(&structure[cursor..])?.to_owned();
                    let name_len = name
                        .len()
                        .checked_add(1)
                        .ok_or_else(|| error("node name overflow"))?;
                    cursor = align4(
                        cursor
                            .checked_add(name_len)
                            .ok_or_else(|| error("node name overflow"))?,
                    )?;
                    if cursor > structure.len() {
                        return Err(error("node name exceeds FDT structure block"));
                    }
                    let parent = stack.last().copied();
                    if parent.is_none() && !nodes.is_empty() {
                        return Err(error("FDT contains more than one root node"));
                    }
                    let path = match parent {
                        None => "/".to_owned(),
                        Some(index) if nodes[index].path == "/" => format!("/{}", name),
                        Some(index) => format!("{}/{}", nodes[index].path, name),
                    };
                    let index = nodes.len();
                    nodes.push(RuntimeNode {
                        path,
                        parent,
                        children: Vec::new(),
                        properties: BTreeMap::new(),
                        enabled: parent.map(|p| nodes[p].enabled).unwrap_or(true),
                    });
                    if let Some(parent) = parent {
                        nodes[parent].children.push(index);
                    }
                    stack.push(index);
                }
                FDT_END_NODE => {
                    if stack.pop().is_none() {
                        return Err(error("unbalanced FDT_END_NODE"));
                    }
                }
                FDT_PROP => {
                    let node = *stack
                        .last()
                        .ok_or_else(|| error("FDT property outside a node"))?;
                    let length = read_u32(structure, cursor)? as usize;
                    let name_offset = read_u32(structure, cursor + 4)? as usize;
                    cursor = cursor
                        .checked_add(8)
                        .ok_or_else(|| error("property header overflow"))?;
                    let value = checked_slice(structure, cursor, length)?.to_vec();
                    cursor = align4(
                        cursor
                            .checked_add(length)
                            .ok_or_else(|| error("property length overflow"))?,
                    )?;
                    let name_data = strings
                        .get(name_offset..)
                        .ok_or_else(|| error("property name offset out of bounds"))?;
                    let property_name = c_string(name_data)?.to_owned();
                    if nodes[node]
                        .properties
                        .insert(property_name, value)
                        .is_some()
                    {
                        return Err(error("duplicate property in FDT node"));
                    }
                }
                FDT_NOP => {}
                FDT_END => {
                    if !stack.is_empty() {
                        return Err(error("FDT ended with unclosed nodes"));
                    }
                    if cursor != structure.len() {
                        return Err(error("FDT_END is not the final structure token"));
                    }
                    saw_end = true;
                    break;
                }
                _ => return Err(error("unknown FDT structure token")),
            }
        }

        if !saw_end || nodes.first().map(|node| node.path.as_str()) != Some("/") {
            return Err(error("FDT structure has no valid root or END token"));
        }

        for index in 0..nodes.len() {
            let status = nodes[index].property("status");
            let own_enabled = match status {
                None => true,
                Some(value) => {
                    let strings = decode_string_list(value);
                    strings.len() == 1 && (strings[0] == "okay" || strings[0] == "ok")
                }
            };
            let parent_enabled = nodes[index]
                .parent
                .map(|p| nodes[p].enabled)
                .unwrap_or(true);
            nodes[index].enabled = parent_enabled && own_enabled;
        }

        let mut phandles = BTreeMap::new();
        for (index, node) in nodes.iter().enumerate() {
            for name in ["phandle", "linux,phandle"] {
                if let Some(value) = node.property(name) {
                    let handle = cells_value(value)?;
                    if handle == 0 || handle == u32::MAX {
                        return Err(error("reserved phandle value"));
                    }
                    if let Some(previous) = phandles.insert(handle, index) {
                        if previous != index {
                            return Err(error("duplicate phandle in runtime FDT"));
                        }
                    }
                }
            }
        }

        Ok(Self { nodes, phandles })
    }

    fn cell_count(
        &self,
        node_index: usize,
        property: &str,
        default: u32,
    ) -> Result<u32, Box<dyn Error>> {
        match self.nodes[node_index].property(property) {
            Some(value) => cells_value(value),
            None => Ok(default),
        }
    }

    fn translate_address(
        &self,
        mut address: u64,
        size: u64,
        mut bus: usize,
    ) -> Result<u64, Box<dyn Error>> {
        while let Some(parent) = self.nodes[bus].parent {
            let ranges = match self.nodes[bus].property("ranges") {
                Some(value) => value,
                None => {
                    return Err(error(format!(
                        "{} has no ranges property",
                        self.nodes[bus].path
                    )))
                }
            };
            if ranges.is_empty() {
                bus = parent;
                continue;
            }

            let child_cells = self.cell_count(bus, "#address-cells", 2)?;
            let parent_cells = self.cell_count(parent, "#address-cells", 2)?;
            let size_cells = self.cell_count(bus, "#size-cells", 1)?;
            let tuple_cells = child_cells
                .checked_add(parent_cells)
                .and_then(|v| v.checked_add(size_cells))
                .ok_or_else(|| error("ranges tuple cell count overflow"))?;
            if tuple_cells == 0 || ranges.len() % (tuple_cells as usize * 4) != 0 {
                return Err(error(format!(
                    "{} has malformed ranges",
                    self.nodes[bus].path
                )));
            }

            let mut cursor = 0usize;
            let mut translated = None;
            while cursor < ranges.len() {
                let child_base = read_cells(ranges, &mut cursor, child_cells)?;
                let parent_base = read_cells(ranges, &mut cursor, parent_cells)?;
                let window_size = read_cells(ranges, &mut cursor, size_cells)?;
                let address_end = address
                    .checked_add(size)
                    .ok_or_else(|| error("resource address overflow"))?;
                let window_end = child_base
                    .checked_add(window_size)
                    .ok_or_else(|| error("ranges window overflow"))?;
                if address >= child_base && address_end <= window_end {
                    translated = Some(
                        parent_base
                            .checked_add(address - child_base)
                            .ok_or_else(|| error("translated address overflow"))?,
                    );
                    break;
                }
            }
            address = translated.ok_or_else(|| {
                error(format!(
                    "{} does not translate resource address",
                    self.nodes[bus].path
                ))
            })?;
            bus = parent;
        }
        Ok(address)
    }

    pub fn reg_ranges(&self, node_index: usize) -> Result<Vec<RegRange>, Box<dyn Error>> {
        let node = self
            .nodes
            .get(node_index)
            .ok_or_else(|| error("node index out of bounds"))?;
        let bus = node
            .parent
            .ok_or_else(|| error("root node has no reg parent"))?;
        let address_cells = self.cell_count(bus, "#address-cells", 2)?;
        let size_cells = self.cell_count(bus, "#size-cells", 1)?;
        let tuple_cells = address_cells
            .checked_add(size_cells)
            .ok_or_else(|| error("reg tuple overflow"))?;
        if tuple_cells == 0 {
            return Err(error("empty reg tuple"));
        }
        let data = node
            .property("reg")
            .ok_or_else(|| error(format!("{} has no reg property", node.path)))?;
        if data.len() % (tuple_cells as usize * 4) != 0 {
            return Err(error(format!("{} has malformed reg property", node.path)));
        }

        let mut ranges = Vec::new();
        let mut cursor = 0usize;
        while cursor < data.len() {
            let address = read_cells(data, &mut cursor, address_cells)?;
            let size = read_cells(data, &mut cursor, size_cells)?;
            let address = self.translate_address(address, size, bus)?;
            ranges.push(RegRange { address, size });
        }
        Ok(ranges)
    }

    pub fn provider_references(
        &self,
        node_index: usize,
    ) -> Result<Vec<ProviderReference>, Box<dyn Error>> {
        const PROVIDERS: &[(&str, &str)] = &[
            ("clocks", "#clock-cells"),
            ("resets", "#reset-cells"),
            ("phys", "#phy-cells"),
            ("dmas", "#dma-cells"),
            ("iommus", "#iommu-cells"),
            ("power-domains", "#power-domain-cells"),
            ("interconnects", "#interconnect-cells"),
            ("interrupts-extended", "#interrupt-cells"),
        ];
        let node = self
            .nodes
            .get(node_index)
            .ok_or_else(|| error("node index out of bounds"))?;
        let mut references = Vec::new();
        for (property, count_property) in PROVIDERS {
            let Some(data) = node.property(property) else {
                continue;
            };
            if data.len() % 4 != 0 {
                return Err(error(format!("{} has malformed {}", node.path, property)));
            }
            let mut cursor = 0usize;
            while cursor < data.len() {
                let handle = read_u32(data, cursor)?;
                cursor += 4;
                let provider_index = *self.phandles.get(&handle).ok_or_else(|| {
                    error(format!(
                        "{} references unknown phandle 0x{handle:08x}",
                        node.path
                    ))
                })?;
                let count = self.cell_count(provider_index, count_property, 0)?;
                let mut arguments = Vec::new();
                for _ in 0..count {
                    arguments.push(read_u32(data, cursor)?);
                    cursor += 4;
                }
                references.push(ProviderReference {
                    property,
                    provider_path: self.nodes[provider_index].path.clone(),
                    arguments,
                });
            }
        }
        // Pinctrl state properties are phandle lists. Unlike clocks and
        // resets, their consumer-side entries do not carry provider cells.
        for (name, data) in node.properties.iter() {
            let is_pinctrl_state = name
                .strip_prefix("pinctrl-")
                .map(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
                })
                .unwrap_or(false);
            if !is_pinctrl_state {
                continue;
            }
            if data.len() % 4 != 0 {
                return Err(error(format!("{} has malformed {}", node.path, name)));
            }
            for cell in data.chunks_exact(4) {
                let handle = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);
                let provider_index = *self.phandles.get(&handle).ok_or_else(|| {
                    error(format!(
                        "{} references unknown pinctrl phandle 0x{handle:08x}",
                        node.path
                    ))
                })?;
                references.push(ProviderReference {
                    property: "pinctrl",
                    provider_path: self.nodes[provider_index].path.clone(),
                    arguments: Vec::new(),
                });
            }
        }

        // The interrupt-parent may be inherited from any ancestor. Resolve
        // ordinary interrupts using that provider's #interrupt-cells.
        if let Some(data) = node.property("interrupts") {
            let mut ancestor = Some(node_index);
            let mut interrupt_parent = None;
            while let Some(index) = ancestor {
                if let Some(value) = self.nodes[index].property("interrupt-parent") {
                    interrupt_parent = Some(cells_value(value)?);
                    break;
                }
                ancestor = self.nodes[index].parent;
            }
            let handle = interrupt_parent.ok_or_else(|| {
                error(format!(
                    "{} has interrupts but no interrupt-parent",
                    node.path
                ))
            })?;
            let provider_index = *self.phandles.get(&handle).ok_or_else(|| {
                error(format!(
                    "{} references unknown interrupt-parent phandle 0x{handle:08x}",
                    node.path
                ))
            })?;
            let count = self.cell_count(provider_index, "#interrupt-cells", 0)?;
            if count == 0 || data.len() % (count as usize * 4) != 0 {
                return Err(error(format!("{} has malformed interrupts", node.path)));
            }
            let mut cursor = 0usize;
            while cursor < data.len() {
                let mut arguments = Vec::new();
                for _ in 0..count {
                    arguments.push(read_u32(data, cursor)?);
                    cursor += 4;
                }
                references.push(ProviderReference {
                    property: "interrupts",
                    provider_path: self.nodes[provider_index].path.clone(),
                    arguments,
                });
            }
        }

        Ok(references)
    }

    pub fn node_index_by_path(&self, path: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.path == path)
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_string_list, read_cells, RuntimeFdt};

    fn push_word(output: &mut Vec<u8>, value: u32) {
        output.extend_from_slice(&value.to_be_bytes());
    }

    fn begin_node(output: &mut Vec<u8>, name: &str) {
        push_word(output, 1);
        output.extend_from_slice(name.as_bytes());
        output.push(0);
        while output.len() % 4 != 0 {
            output.push(0);
        }
    }

    fn end_node(output: &mut Vec<u8>) {
        push_word(output, 2);
    }

    fn property(output: &mut Vec<u8>, name_offset: u32, value: &[u8]) {
        push_word(output, 3);
        push_word(output, value.len() as u32);
        push_word(output, name_offset);
        output.extend_from_slice(value);
        while output.len() % 4 != 0 {
            output.push(0);
        }
    }

    fn cell(value: u32) -> [u8; 4] {
        value.to_be_bytes()
    }

    fn fixture() -> Vec<u8> {
        let names = [
            "#address-cells",
            "#size-cells",
            "ranges",
            "phandle",
            "#clock-cells",
            "#interrupt-cells",
            "compatible",
            "status",
            "reg",
            "clocks",
            "pinctrl-0",
            "interrupt-parent",
            "interrupts",
        ];
        let mut strings = Vec::new();
        let mut offsets = Vec::new();
        for name in names {
            offsets.push(strings.len() as u32);
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
        }

        let mut structure = Vec::new();
        begin_node(&mut structure, "");
        property(&mut structure, offsets[0], &cell(1));
        property(&mut structure, offsets[1], &cell(1));

        begin_node(&mut structure, "soc");
        property(&mut structure, offsets[0], &cell(1));
        property(&mut structure, offsets[1], &cell(1));
        let mut ranges = Vec::new();
        ranges.extend_from_slice(&cell(0));
        ranges.extend_from_slice(&cell(0x01c0_0000));
        ranges.extend_from_slice(&cell(0x0040_0000));
        property(&mut structure, offsets[2], &ranges);

        begin_node(&mut structure, "clock-controller");
        property(&mut structure, offsets[3], &cell(7));
        property(&mut structure, offsets[4], &cell(1));
        end_node(&mut structure);

        begin_node(&mut structure, "interrupt-controller");
        property(&mut structure, offsets[3], &cell(10));
        property(&mut structure, offsets[5], &cell(2));
        end_node(&mut structure);

        begin_node(&mut structure, "pinctrl-state");
        property(&mut structure, offsets[3], &cell(9));
        end_node(&mut structure);

        begin_node(&mut structure, "mmc@f000");
        property(&mut structure, offsets[6], b"allwinner,sun7i-a20-mmc\0");
        property(&mut structure, offsets[7], b"okay\0");
        let mut reg = Vec::new();
        reg.extend_from_slice(&cell(0x0000_f000));
        reg.extend_from_slice(&cell(0x1000));
        property(&mut structure, offsets[8], &reg);
        let mut clocks = Vec::new();
        clocks.extend_from_slice(&cell(7));
        clocks.extend_from_slice(&cell(3));
        property(&mut structure, offsets[9], &clocks);
        property(&mut structure, offsets[10], &cell(9));
        property(&mut structure, offsets[11], &cell(10));
        let mut interrupts = Vec::new();
        interrupts.extend_from_slice(&cell(0));
        interrupts.extend_from_slice(&cell(60));
        property(&mut structure, offsets[12], &interrupts);
        end_node(&mut structure);

        begin_node(&mut structure, "disabled-device");
        property(&mut structure, offsets[7], b"disabled\0");
        begin_node(&mut structure, "child");
        end_node(&mut structure);
        end_node(&mut structure);

        end_node(&mut structure);
        end_node(&mut structure);
        push_word(&mut structure, 9);

        let structure_offset = 56usize;
        let strings_offset = structure_offset + structure.len();
        let total_size = strings_offset + strings.len();
        let mut blob = Vec::with_capacity(total_size);
        for value in [
            0xd00d_feed,
            total_size as u32,
            structure_offset as u32,
            strings_offset as u32,
            40,
            17,
            16,
            0,
            strings.len() as u32,
            structure.len() as u32,
        ] {
            push_word(&mut blob, value);
        }
        blob.extend_from_slice(&[0; 16]); // Empty memory-reservation map.
        blob.extend_from_slice(&structure);
        blob.extend_from_slice(&strings);
        blob
    }

    #[test]
    fn decodes_big_endian_64_bit_cells() {
        let data = [0x00, 0x00, 0x00, 0x01, 0x23, 0x45, 0x67, 0x89];
        let mut cursor = 0;
        assert_eq!(
            read_cells(&data, &mut cursor, 2).unwrap(),
            0x0000_0001_2345_6789
        );
        assert_eq!(cursor, 8);
    }

    #[test]
    fn rejects_oversized_cell_counts() {
        let mut cursor = 0;
        assert!(read_cells(&[], &mut cursor, 3).is_err());
    }

    #[test]
    fn decodes_nul_separated_compatible_strings() {
        assert_eq!(
            decode_string_list(b"allwinner,sun7i-a20-mmc\0vendor,other\0"),
            vec!["allwinner,sun7i-a20-mmc", "vendor,other"]
        );
    }

    #[test]
    fn parses_runtime_tree_and_resolves_mmc_resources() {
        let fdt = RuntimeFdt::parse(&fixture()).unwrap();
        let mmc = fdt.node_index_by_path("/soc/mmc@f000").unwrap();
        assert!(fdt.nodes[mmc].enabled);
        assert_eq!(fdt.nodes[mmc].compatible(), vec!["allwinner,sun7i-a20-mmc"]);

        // Decode the child-bus address and translate it through /soc/ranges.
        let reg = fdt.reg_ranges(mmc).unwrap();
        assert_eq!(reg.len(), 1);
        assert_eq!(reg[0].address, 0x01c0_f000);
        assert_eq!(reg[0].size, 0x1000);

        let providers = fdt.provider_references(mmc).unwrap();
        assert_eq!(providers.len(), 3);
        assert!(providers.iter().any(|reference| {
            reference.property == "clocks"
                && reference.provider_path == "/soc/clock-controller"
                && reference.arguments == vec![3]
        }));
        assert!(providers.iter().any(|reference| {
            reference.property == "pinctrl" && reference.provider_path == "/soc/pinctrl-state"
        }));
        assert!(providers.iter().any(|reference| {
            reference.property == "interrupts"
                && reference.provider_path == "/soc/interrupt-controller"
                && reference.arguments == vec![0, 60]
        }));

        // Disabled status propagates to descendants.
        let disabled = fdt.node_index_by_path("/soc/disabled-device").unwrap();
        let child = fdt
            .node_index_by_path("/soc/disabled-device/child")
            .unwrap();
        assert!(!fdt.nodes[disabled].enabled);
        assert!(!fdt.nodes[child].enabled);
    }

    #[test]
    fn rejects_bad_magic_and_truncated_headers() {
        assert!(RuntimeFdt::parse(&[]).is_err());
        assert!(RuntimeFdt::parse(&[0; 40]).is_err());
    }
}
