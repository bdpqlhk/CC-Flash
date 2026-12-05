    use super::{evict_oldest_meta, UpMeta};
    use std::collections::HashMap;

    #[test]
    fn evict_oldest_meta_removes_lowest_seq_first_and_keeps_cap() {
        let mut m: HashMap<String, UpMeta> = HashMap::new();
        for (i, k) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            m.insert(
                k.to_string(),
                UpMeta { val: k.to_string(), seq: (i as u64) + 10 },
            );
        }
        evict_oldest_meta(&mut m, 2);
        assert_eq!(m.len(), 2);
        assert!(!m.contains_key("a") && !m.contains_key("b") && !m.contains_key("c"));
        // 再淘汰一轮: 剩余中 seq 最小的继续出局, 不会 panic/死循环
        evict_oldest_meta(&mut m, 1);
        assert_eq!(m.len(), 1);
        assert!(m.contains_key("e"));
    }
