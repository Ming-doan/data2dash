/// Every sign of up to three characters that an operator or a parameter can
/// have.
pub fn signs() -> Vec<String> {
    let mut signs = vec![String::new()];
    let mut start = 0;
    for _ in 0..3 {
        let end = signs.len();
        for index in start..end {
            for c in "+-*/%=<>!~&|^#?@:$.".chars() {
                signs.push(format!("{}{c}", signs[index]));
            }
        }
        start = end;
    }
    signs
}
