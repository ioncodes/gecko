use super::super::aes::BLOCK_SIZE;
use super::{Nand, PAGE_SIZE};
use aes::Aes128;
use aes::cipher::{Block, BlockDecryptMut, KeyIvInit};

const CLUSTER_SIZE: usize = 0x4000;

const SUPERBLOCK_START: u32 = 0x1FC0_0000;
const SUPERBLOCK_SIZE: usize = 0x40000;
const SUPERBLOCK_COUNT: u32 = 16;
const SUPERBLOCK_MAGIC: &[u8] = b"SFFS";
const SUPERBLOCK_GENERATION: usize = 4;
const SUPERBLOCK_ENTRIES: usize = 0x1000C;

const ENTRY_SIZE: usize = 32;
const ENTRY_COUNT: usize = (SUPERBLOCK_SIZE - SUPERBLOCK_ENTRIES) / ENTRY_SIZE;
const ENTRY_NAME_SIZE: usize = 12;
const ENTRY_CHILD: usize = 14;
const ENTRY_SIBLING: usize = 16;
const ENTRY_FILE_SIZE: usize = 18;
const NO_ENTRY: usize = 0xFFFF;

const SYSCONF_PATH: [&[u8]; 3] = [b"shared2", b"sys", b"SYSCONF"];
const SYSCONF_MAGIC: &[u8] = b"SCv0";
const SYSCONF_FOOTER: &[u8] = b"SCed";

struct Superblock {
    data: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    data: &'a [u8],
}

impl Nand {
    pub(crate) fn read_sysconf(&mut self, key: &[u8; 16]) -> Vec<u8> {
        let superblock = self.read_superblock();
        let entry = superblock.lookup(&SYSCONF_PATH);

        assert_eq!(entry.file_size(), CLUSTER_SIZE, "unexpected SYSCONF size");

        let mut data = self.read_cluster(entry.child());
        self::decrypt(key, &mut data);

        assert!(
            data.starts_with(SYSCONF_MAGIC) && data.ends_with(SYSCONF_FOOTER),
            "invalid NAND SYSCONF"
        );

        data
    }

    fn read_superblock(&mut self) -> Superblock {
        let (address, _) = (0..SUPERBLOCK_COUNT)
            .map(|index| SUPERBLOCK_START + index * SUPERBLOCK_SIZE as u32)
            .filter_map(|address| {
                let header = self.read_data(address, PAGE_SIZE);

                header
                    .starts_with(SUPERBLOCK_MAGIC)
                    .then(|| (address, self::read_u32(&header, SUPERBLOCK_GENERATION)))
            })
            .max_by_key(|&(_, generation)| generation)
            .expect("NAND has no filesystem superblock");

        Superblock {
            data: self.read_data(address, SUPERBLOCK_SIZE),
        }
    }

    fn read_cluster(&mut self, cluster: usize) -> Vec<u8> {
        self.read_data((cluster * CLUSTER_SIZE) as u32, CLUSTER_SIZE)
    }

    fn read_data(&mut self, address: u32, length: usize) -> Vec<u8> {
        assert_eq!(address as usize % PAGE_SIZE, 0);
        assert_eq!(length % PAGE_SIZE, 0);

        let first_page = address / PAGE_SIZE as u32;
        let page_count = (length / PAGE_SIZE) as u32;

        (first_page..first_page + page_count)
            .flat_map(|page| self.read_page(page, 0, PAGE_SIZE))
            .collect()
    }
}

impl Superblock {
    fn entry(&self, index: usize) -> Entry<'_> {
        let start = SUPERBLOCK_ENTRIES + index * ENTRY_SIZE;

        Entry {
            data: &self.data[start..start + ENTRY_SIZE],
        }
    }

    fn lookup(&self, path: &[&[u8]]) -> Entry<'_> {
        path.iter()
            .fold(self.entry(0), |directory, name| self.find_child(directory, name))
    }

    fn find_child(&self, directory: Entry<'_>, name: &[u8]) -> Entry<'_> {
        let mut index = directory.child();

        for _ in 0..ENTRY_COUNT {
            assert_ne!(index, NO_ENTRY, "NAND has no entry named {}", name.escape_ascii());

            let entry = self.entry(index);
            if entry.name() == name {
                return entry;
            }

            index = entry.sibling();
        }

        panic!("cyclic NAND directory while looking up {}", name.escape_ascii());
    }
}

impl Entry<'_> {
    fn name(&self) -> &[u8] {
        let name = &self.data[..ENTRY_NAME_SIZE];
        let length = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());

        &name[..length]
    }

    fn child(&self) -> usize {
        self::read_u16(self.data, ENTRY_CHILD) as usize
    }

    fn sibling(&self) -> usize {
        self::read_u16(self.data, ENTRY_SIBLING) as usize
    }

    fn file_size(&self) -> usize {
        self::read_u32(self.data, ENTRY_FILE_SIZE) as usize
    }
}

fn decrypt(key: &[u8; 16], data: &mut [u8]) {
    let mut cipher = cbc::Decryptor::<Aes128>::new(key.into(), &[0; BLOCK_SIZE].into());

    data.chunks_exact_mut(BLOCK_SIZE)
        .map(Block::<Aes128>::from_mut_slice)
        .for_each(|block| cipher.decrypt_block_mut(block));
}

fn read_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes(data[offset..offset + 2].try_into().unwrap())
}

fn read_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
}
