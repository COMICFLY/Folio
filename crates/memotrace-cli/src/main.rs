use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use std::net::SocketAddr;
use std::path::PathBuf;
use wx_core::Contact;
use wx_exporter::{ExportFormat, ExportOptions, export_messages};

#[derive(Parser)]
#[command(
    name = "memotrace",
    version,
    about = "Clean-room Rust reconstruction of MemoTrace (WeChatMsg) — Local WeChat DB Decrypt, Viewer, Analytics & Exporter"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, Copy, ValueEnum)]
enum DbVersionArg {
    V3,
    V4,
}

#[derive(Clone, Copy, ValueEnum)]
enum FormatArg {
    Txt,
    AiTxt,
    Csv,
    Md,
    Json,
    Html,
    Xlsx,
    Docx,
    Pdf,
}

impl From<FormatArg> for ExportFormat {
    fn from(value: FormatArg) -> Self {
        match value {
            FormatArg::Txt => Self::Txt,
            FormatArg::AiTxt => Self::AiTxt,
            FormatArg::Csv => Self::Csv,
            FormatArg::Md => Self::Markdown,
            FormatArg::Json => Self::Json,
            FormatArg::Html => Self::Html,
            FormatArg::Xlsx => Self::Xlsx,
            FormatArg::Docx => Self::Docx,
            FormatArg::Pdf => Self::Pdf,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the embedded local Desktop Web UI server
    Serve {
        #[arg(long, default_value = "127.0.0.1:18443")]
        addr: SocketAddr,
        #[arg(long)]
        db_dir: Option<PathBuf>,
        #[arg(long, default_value = "./memotrace_config.json")]
        config: PathBuf,
        #[arg(long, default_value_t = false)]
        open: bool,
    },
    /// Detect running local WeChat PC v3/v4 processes and resolve version offsets
    Detect {
        #[arg(long)]
        version_list: Option<PathBuf>,
    },
    /// Decrypt a single WeChat PC v3 (SQLCipher 3) or v4 (SQLCipher 4) SQLite database
    DecryptDb {
        #[arg(long, value_enum, default_value_t = DbVersionArg::V3)]
        version: DbVersionArg,
        /// 64-char hex raw key (32 bytes)
        #[arg(long)]
        key: String,
        input: PathBuf,
        output: PathBuf,
    },
    /// Parallel-decrypt an entire directory of WeChat `.db` files using Rayon
    DecryptDbDir {
        #[arg(long, value_enum, default_value_t = DbVersionArg::V3)]
        version: DbVersionArg,
        #[arg(long)]
        key: String,
        src_dir: PathBuf,
        dest_dir: PathBuf,
    },
    /// Decrypt a single WeChat v3 or v4 `.dat` image file
    DecryptDat {
        /// Optional single-byte XOR key in hex (e.g. `5a`), required for v4 tail XOR
        #[arg(long)]
        xor_key: Option<String>,
        input: PathBuf,
        out_dir: PathBuf,
    },
    /// Parallel-decrypt a directory of WeChat `.dat` images using Rayon
    DecryptDatDir {
        #[arg(long)]
        xor_key: Option<String>,
        src_dir: PathBuf,
        dest_dir: PathBuf,
    },
    /// Incrementally merge historical decrypted SQLite databases into a target DB directory
    Merge {
        #[arg(long)]
        dst_dir: PathBuf,
        #[arg(long)]
        src_dir: PathBuf,
    },
    /// List contacts in a decrypted WeChat database directory
    Contacts {
        #[arg(long)]
        db_dir: PathBuf,
        #[arg(long, default_value_t = 30)]
        limit: usize,
        #[arg(long)]
        export_csv: Option<PathBuf>,
    },
    /// Full-text keyword search across messages
    Search {
        #[arg(long)]
        db_dir: PathBuf,
        #[arg(long)]
        keyword: String,
        #[arg(long)]
        wxid: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Generate annual / contact analytics report with Jieba Chinese word frequency
    Stats {
        #[arg(long)]
        db_dir: PathBuf,
        #[arg(long)]
        wxid: String,
        #[arg(long)]
        stopwords: Option<PathBuf>,
        #[arg(long)]
        new_words: Option<PathBuf>,
        #[arg(long)]
        out_json: Option<PathBuf>,
    },
    /// Export chat history for a specific wxid (HTML/PDF/DOCX/XLSX/CSV/MD/JSON/TXT/AI-TXT)
    Export {
        #[arg(long)]
        db_dir: PathBuf,
        #[arg(long)]
        wxid: String,
        #[arg(long, value_enum, default_value_t = FormatArg::Html)]
        format: FormatArg,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long)]
        template_html: Option<PathBuf>,
        #[arg(long)]
        pdf_template_html: Option<PathBuf>,
    },
    /// Batch-export all contacts' chats in a single run
    ExportAll {
        #[arg(long)]
        db_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = FormatArg::Csv)]
        format: FormatArg,
        #[arg(long)]
        out_dir: PathBuf,
    },
}

fn parse_xor_key(s: Option<String>) -> Result<Option<u8>> {
    match s {
        Some(h) => Ok(Some(u8::from_str_radix(
            h.trim().trim_start_matches("0x"),
            16,
        )?)),
        None => Ok(None),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    // Double-click / no-arg launch: start local desktop UI and open app window automatically.
    let Some(command) = cli.command else {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let config_path = exe_dir.join("memotrace_rs_config.json");
        let addr: SocketAddr = "127.0.0.1:18443".parse()?;
        memotrace_web::serve(addr, config_path, None, true).await?;
        return Ok(());
    };

    match command {
        Commands::Serve {
            addr,
            db_dir,
            config,
            open,
        } => {
            memotrace_web::serve(addr, config, db_dir, open).await?;
        }
        Commands::Detect { version_list } => {
            let list = wx_decrypt::discover_wechat_processes(version_list.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&list)?);
        }
        Commands::DecryptDb {
            version,
            key,
            input,
            output,
        } => {
            match version {
                DbVersionArg::V3 => wx_decrypt::decrypt_db_file_v3(&key, &input, &output)?,
                DbVersionArg::V4 => wx_decrypt::decrypt_db_file_v4(&key, &input, &output)?,
            }
            println!("Decrypted {} -> {}", input.display(), output.display());
        }
        Commands::DecryptDbDir {
            version,
            key,
            src_dir,
            dest_dir,
        } => {
            let report = match version {
                DbVersionArg::V3 => wx_decrypt::decrypt_db_dir_v3(&key, &src_dir, &dest_dir)?,
                DbVersionArg::V4 => wx_decrypt::decrypt_db_dir_v4(&key, &src_dir, &dest_dir)?,
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::DecryptDat {
            xor_key,
            input,
            out_dir,
        } => {
            let hint = parse_xor_key(xor_key)?;
            let out = wx_decrypt::decode_dat_file(&input, &out_dir, hint)?;
            println!("Decoded {} -> {}", input.display(), out.display());
        }
        Commands::DecryptDatDir {
            xor_key,
            src_dir,
            dest_dir,
        } => {
            let hint = parse_xor_key(xor_key)?;
            let report = wx_decrypt::batch_decode_dat_dir(&src_dir, &dest_dir, hint)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::Merge { dst_dir, src_dir } => {
            let added = wx_db::merge_db_dir(&dst_dir, &src_dir)?;
            println!(
                "Merged {} -> {} ({added} rows inserted)",
                src_dir.display(),
                dst_dir.display()
            );
        }
        Commands::Contacts {
            db_dir,
            limit,
            export_csv,
        } => {
            let db = wx_db::open_database(&db_dir)?;
            let contacts = db.get_contacts()?;
            if let Some(csv_path) = export_csv {
                let p = wx_exporter::batch::export_contacts_csv(&contacts, csv_path)?;
                println!("Exported {} contacts -> {}", contacts.len(), p.display());
            } else {
                println!(
                    "Detected {:?} database, {} contacts total (showing first {}):",
                    db.version(),
                    contacts.len(),
                    limit.min(contacts.len())
                );
                for c in contacts.into_iter().take(limit) {
                    println!("  {:<28} | {} ({})", c.wxid, c.display_name(), c.alias);
                }
            }
        }
        Commands::Search {
            db_dir,
            keyword,
            wxid,
            limit,
        } => {
            let db = wx_db::open_database(&db_dir)?;
            let hits = db.get_messages_by_keyword(wxid.as_deref(), &keyword, None, limit)?;
            println!("Found {} matches for '{}':", hits.len(), keyword);
            for m in hits {
                println!(
                    "[{}] ({}) {}: {}",
                    m.str_time,
                    m.talker_id,
                    m.display_name,
                    m.to_text()
                );
            }
        }
        Commands::Stats {
            db_dir,
            wxid,
            stopwords,
            new_words,
            out_json,
        } => {
            let db = wx_db::open_database(&db_dir)?;
            let msgs = db.get_messages(&wxid, None)?;
            let report =
                wx_db::generate_annual_report(&msgs, stopwords.as_deref(), new_words.as_deref());
            let json = serde_json::to_string_pretty(&report)?;
            if let Some(p) = out_json {
                std::fs::write(&p, &json)?;
                println!("Saved analytics report -> {}", p.display());
            } else {
                println!("{json}");
            }
        }
        Commands::Export {
            db_dir,
            wxid,
            format,
            out_dir,
            template_html,
            pdf_template_html,
        } => {
            let db = wx_db::open_database(&db_dir)?;
            let contact = db.get_contact_by_username(&wxid)?.unwrap_or_else(|| Contact {
                wxid: wxid.clone(),
                nickname: wxid.clone(),
                ..Contact::default()
            });
            let messages = db.get_messages(&wxid, None)?;
            let group_members = if contact.is_chatroom() {
                db.get_chatroom_members(&contact.wxid).unwrap_or_default()
            } else {
                Vec::new()
            };
            let opts = ExportOptions {
                output_dir: out_dir,
                template_html_path: template_html,
                pdf_template_html_path: pdf_template_html,
                group_members,
                ..ExportOptions::default()
            };
            let path = export_messages(format.into(), &contact, &messages, &opts)?;
            println!(
                "Exported {} messages for {} -> {}",
                messages.len(),
                contact.display_name(),
                path.display()
            );
        }
        Commands::ExportAll {
            db_dir,
            format,
            out_dir,
        } => {
            let db = wx_db::open_database(&db_dir)?;
            let opts = ExportOptions {
                output_dir: out_dir,
                ..ExportOptions::default()
            };
            let outputs = wx_exporter::batch::export_all_contacts(db.as_ref(), format.into(), &opts)?;
            println!("Batch exported {} contacts.", outputs.len());
        }
    }
    Ok(())
}
