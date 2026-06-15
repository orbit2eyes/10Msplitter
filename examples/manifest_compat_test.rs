// Test manifest format compatibility (smoke test).
// Verifies that we can write and read back our own manifest format.

fn main() {
    let output_folder = std::env::current_dir().unwrap().join("test_manifest_out");
    std::fs::create_dir_all(&output_folder).unwrap();

    // Create a manifest, save it, and load it back.
    let mut manifest = tensplitter::manifest::Manifest {
        total_parts: 5,
        completed_parts: vec![1, 2, 3],
        skipped_existing: vec![],
        skipped_history: vec![4, 5],
    };

    tensplitter::manifest::save_manifest(&output_folder, &mut manifest);
    println!("Saved manifest to {}", output_folder.display());

    let loaded = tensplitter::manifest::load_manifest(
        &output_folder,
        std::path::Path::new("test_input.mkv"),
        5,
    );
    println!("Loaded total_parts: {}", loaded.total_parts);
    println!("Loaded completed_parts: {:?}", loaded.completed_parts);
    println!("Loaded skipped_history: {:?}", loaded.skipped_history);

    assert_eq!(loaded.total_parts, 5);
    assert_eq!(loaded.completed_parts, vec![1, 2, 3]);
    assert_eq!(loaded.skipped_history, vec![4, 5]);
    println!("✅ Manifest round-trip successful");

    // Clean up
    let _ = std::fs::remove_dir_all(&output_folder);
}
