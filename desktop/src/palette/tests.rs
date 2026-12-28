use super::score;

#[test]
fn ranks_exact_prefix_words_and_subsequences_in_order() {
    let query = "road";
    let rank = |title| score(query, title).unwrap();
    assert!(rank("road") < rank("roadmap review"));
    assert!(rank("roadmap review") < rank("next roadmap"));
    assert!(rank("next roadmap") < rank("broad discussion"));
    assert!(rank("broad discussion") < rank("release on a deadline"));
    assert!(score("zebra", "roadmap review").is_none());
    assert!(score("r r", "roadmap review").is_some());
}
