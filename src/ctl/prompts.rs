//! `ctl prompts` client-side command.

/// `seance ctl prompts [query]` — list / filter precanned prompts.
pub(crate) fn run_prompts(args: Vec<String>, json_out: bool) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "prompts [query]\n  List precanned prompts (builtins + ~/.config/seance/prompts.json).\n  \
             GUI: ctrl+shift+k opens the palette."
        );
        return 0;
    }
    let _ = crate::prompts::ensure_user_file();
    let q = args.join(" ");
    let all = crate::prompts::load_all();
    let hits = crate::prompts::filter(&all, &q);
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&hits).unwrap_or_else(|_| "[]".into())
        );
    } else {
        for p in &hits {
            println!("{:<18} {}", p.id, p.title);
        }
        if hits.is_empty() {
            println!("(no prompts match)");
        }
    }
    0
}
