//! 虚拟 IPv4 的分配规则：从 RFC 6598 的 CGNAT 共享地址段里挑一个未被占用

use common::{VIRTUAL_IP_CGNAT_BASE, VIRTUAL_IP_POOL_SIZE};

/// 每个 /24 里第一个可分配的主机位：`.2`。
pub const FIRST_HOST_OFFSET: u32 = 2;

/// 每个 /24 里最后一个可分配的主机位：`.254`。
pub const LAST_HOST_OFFSET: u32 = 254;

/// 每个 /24 的可分配主机位数：`.2` – `.254` 共 253 个。
const HOSTS_PER_SUBNET: usize = (LAST_HOST_OFFSET - FIRST_HOST_OFFSET + 1) as usize;

/// 网段覆盖的 /24 数量：`100.64.0.0/10` 共 2^22 个地址，16384 段。
const SUBNETS_IN_POOL: usize = VIRTUAL_IP_POOL_SIZE as usize / 256;

/// 可分配候选地址总数：16384 段 × 每段 253 个 = 4,145,152。
pub const POOL_SIZE: usize = SUBNETS_IN_POOL * HOSTS_PER_SUBNET;

/// 候选下标 → 绝对地址：按 `/24` 顺序铺开，段内从 `.2` 数到 `.254`。
pub fn address_of(index: usize) -> u32 {
    let hosts = index % HOSTS_PER_SUBNET;
    let subnet = index / HOSTS_PER_SUBNET;
    let address = VIRTUAL_IP_CGNAT_BASE
        .wrapping_add((subnet as u32).wrapping_mul(256))
        .wrapping_add(FIRST_HOST_OFFSET)
        .wrapping_add(hosts as u32);
    // 推导出的地址必须自己认账是可分配的：偏移算错（多进一个 /24、少加
    debug_assert!(is_allocatable(address), "候选 {index} 推导出的地址不可分配");
    address
}

/// 绝对地址是否可分配：必须在 CGNAT /10 内，且主机位落在 `.2` – `.254`。
pub fn is_allocatable(address: u32) -> bool {
    let pool_end = VIRTUAL_IP_CGNAT_BASE.wrapping_add(VIRTUAL_IP_POOL_SIZE);
    if !(VIRTUAL_IP_CGNAT_BASE..pool_end).contains(&address) {
        return false;
    }
    let host = address % 256;
    (FIRST_HOST_OFFSET..=LAST_HOST_OFFSET).contains(&host)
}

/// 从随机起点开始线性探测，返回第一个空闲候选的下标；整池占满返回 `None`。
pub fn probe(start: usize, mut is_free: impl FnMut(usize) -> bool) -> Option<usize> {
    let start = start % POOL_SIZE;
    for offset in 0..POOL_SIZE {
        let candidate = (start + offset) % POOL_SIZE;
        if is_free(candidate) {
            return Some(candidate);
        }
    }
    None
}

/// 随机探测起点：uuid v4（系统 CSPRNG）取 4 字节拼 `u32`，拒绝采样后取模。
pub fn random_probe_start() -> usize {
    let bound = POOL_SIZE as u32;
    // `bound.wrapping_neg() % bound` == `2^32 % bound`：低于它的值直接丢弃。
    let threshold = bound.wrapping_neg() % bound;
    loop {
        let bytes = *uuid::Uuid::new_v4().as_bytes();
        let value = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if value >= threshold {
            return (value % bound) as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 候选表的边界：必须从 `100.64.0.2` 起、到 `100.127.255.254` 止，
    #[test]
    fn candidate_table_spans_pool_without_leaking() {
        assert_eq!(address_of(0), 0x6440_0002, "首个候选必须是 100.64.0.2");
        assert_eq!(
            address_of(POOL_SIZE - 1),
            0x647f_fffe,
            "末个候选必须是 100.127.255.254"
        );
        assert_eq!(POOL_SIZE, 4_145_152, "16384 段 × 每段 253 个可用主机位");
        // 段边界：.254 之后直接跳到下一段的 .2（跳过 .255/.0/.1）。
        assert_eq!(address_of(HOSTS_PER_SUBNET - 1), 0x6440_00fe);
        assert_eq!(address_of(HOSTS_PER_SUBNET), 0x6440_0102);
    }

    /// 候选表必须是 CGNAT /10 内**全部可分配地址**的一个排列：不重、不漏、
    #[test]
    fn candidate_table_enumerates_every_allocatable_address_once() {
        let mut seen = vec![0u8; VIRTUAL_IP_POOL_SIZE as usize];
        for index in 0..POOL_SIZE {
            let address = address_of(index);
            assert!(
                is_allocatable(address),
                "第 {index} 个候选 {} 是保留地址",
                common::format_ipv4(address)
            );
            let host = (address % 256) as usize;
            assert!(
                (FIRST_HOST_OFFSET as usize..=LAST_HOST_OFFSET as usize).contains(&host),
                "候选落到了保留主机位: {}",
                common::format_ipv4(address)
            );
            let slot = (address - VIRTUAL_IP_CGNAT_BASE) as usize;
            assert_eq!(
                seen[slot],
                0,
                "候选 {} 被枚举了两次",
                common::format_ipv4(address)
            );
            seen[slot] = 1;
        }
        // 不重（上面的断言）+ 不越界（可分配判定）+ 不漏（命中数与每段计数
        let marked = seen.iter().filter(|flag| **flag == 1).count();
        assert_eq!(marked, POOL_SIZE, "命中数应与候选数一致");
        for (subnet, chunk) in seen.chunks(256).enumerate() {
            assert_eq!(
                chunk.iter().filter(|flag| **flag == 1).count(),
                HOSTS_PER_SUBNET,
                "第 {subnet} 段的可分配地址数不对"
            );
        }
        // 段首两格（网关/段地址）与段尾一格（广播）必须始终为空——包括
        assert_eq!((seen[0], seen[1]), (0, 0), "100.64.0.0/.1 必须留空");
        assert_eq!(seen[255], 0, "100.64.0.255 必须留空");
        assert_eq!(
            (
                seen[seen.len() - 3],
                seen[seen.len() - 2],
                seen[seen.len() - 1]
            ),
            (1, 1, 0),
            "100.127.255.253/.254 可分配，.255 留空"
        );
    }

    /// 网段外与保留地址一律不可分配（反向校验，防止绕过候选表写脏数据）。
    #[test]
    fn is_allocatable_rejects_reserved_and_out_of_pool() {
        assert!(is_allocatable(0x6440_0002));
        assert!(is_allocatable(0x647f_fffe));
        for address in [
            0x6440_0000_u32, // 100.64.0.0 段地址
            0x6440_0001,     // 100.64.0.1 网关预留
            0x6440_00ff,     // 100.64.0.255 段尾
            0x643f_fffe,     // 网段前 100.63.255.254
            0x6480_0002,     // 网段后 100.128.0.2
            0,               // 0.0.0.0
            u32::MAX,        // 255.255.255.255
        ] {
            assert!(
                !is_allocatable(address),
                "{} 不该被判为可分配",
                common::format_ipv4(address)
            );
        }
    }

    /// 探测：从空闲起点立刻命中；起点被占时线性前进；越界起点回绕；
    #[test]
    fn probe_walks_forward_and_reports_exhaustion() {
        let none_taken = |_: usize| false;
        assert_eq!(probe(0, |_| true), Some(0), "空池从起点直接命中");
        assert_eq!(probe(POOL_SIZE - 1, |_| true), Some(POOL_SIZE - 1));

        // 起点被占：依次取下一个空闲下标。
        assert_eq!(probe(10, |index| index != 10 && index != 11), Some(12));

        // 起点越界（调用方传了大于池长的值）：回绕到池内继续，不 panic。
        assert_eq!(probe(POOL_SIZE + 7, |index| index != 7), Some(8));

        // 全部占用：探测满一圈后放弃，报告池已满。
        assert_eq!(probe(123, none_taken), None);
    }
}
