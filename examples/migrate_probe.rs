//! 端到端验证：导出索引 + 精确迁移（只迁移本工具导出过的文件）
use std::path::PathBuf;
use wx_article_extractor::{export_index, fsio};

fn main() {
    let base = std::env::temp_dir().join(format!("wx_mig_probe_{}", std::process::id()));
    let old = base.join("old");
    let new = base.join("new");
    std::fs::create_dir_all(&old).unwrap();

    // 模拟：工具导出的文件 A + 用户自己的文档 B
    let ours = old.join("学院活动报道.txt");
    let users = old.join("我的备忘.txt");
    std::fs::write(&ours, "our export").unwrap();
    std::fs::write(&users, "user file").unwrap();

    // 只把 A 记入导出索引
    export_index::record(&ours);

    let allowed: std::collections::HashSet<PathBuf> =
        export_index::files_in_dir(&old).into_iter().collect();
    println!("索引中该目录下的文件数: {}", allowed.len());
    assert_eq!(allowed.len(), 1, "索引应只含工具导出的 1 个文件");

    let moved = fsio::migrate_indexed_files(&old, &new, &allowed).unwrap();
    println!("已迁移: {} 个", moved.len());
    for (o, n) in &moved {
        println!("  {} -> {}", o.file_name().unwrap().to_string_lossy(), n.file_name().unwrap().to_string_lossy());
        export_index::replace_path(o, n);
    }

    let ok = moved.len() == 1
        && new.join("学院活动报道.txt").exists()
        && !new.join("我的备忘.txt").exists()
        && old.join("我的备忘.txt").exists();
    println!("结论: {}", if ok { "✅ 只迁移了工具导出的文件，用户文件原地保留" } else { "❌ 行为不符" });

    // 校验：删除迁移后的文件 → validate 应清理该条记录
    std::fs::remove_file(new.join("学院活动报道.txt")).unwrap();
    let removed = export_index::validate();
    println!("删除文件后 validate 清理记录数: {removed}");
    println!(
        "结论: {}",
        if removed >= 1 { "✅ 失效记录已被清理" } else { "❌ 未清理" }
    );

    let _ = std::fs::remove_dir_all(&base);
    if !ok {
        std::process::exit(1);
    }
}
