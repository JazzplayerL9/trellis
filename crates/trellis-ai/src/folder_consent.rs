//! The user's yes to a workshop chat in a folder outside `~/Projects` and `~/TrellisWorkspace`.
//!
//! [`trellis_workbench::trust`] decides whether one is needed. It is asked for before anything
//! is sent to a model, on a card in the chat panel that names the whole folder
//! ([`WorkshopStep::UseFolder`](trellis_proto::workshop_call::WorkshopStep::UseFolder)).
//!
//! The yes is good for that conversation: it is remembered next to it, for this folder in this
//! place (its path, device and inode), and forgotten with it when the user starts a new one.
//! There is no list of allowed folders and no "always".
//!
//! A chat started in a terminal has nobody to show a card, so it is refused, also when the
//! panel's chat in that folder has a yes.

use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use trellis_proto::workshop_call::Synced;
use trellis_workbench::approval::use_folder;
use trellis_workbench::trust::{Trust, judge};
use trellis_workbench::{Project, Surroundings};

use crate::run::{SessionStore, write_private};

/// The file with the yes, in the conversation's folder.
const FILE: &str = "folder-allowed";

const IN_TERMINAL: &str = "a workshop chat can start by itself only in a folder in ~/Projects or \
~/TrellisWorkspace. For another folder you have to agree first, and only the Trellis chat panel \
can ask you: type /workshop and the folder there.";

/// What a yes is remembered for.
fn subject(project: &Project, synced: Option<Synced>) -> std::io::Result<String> {
    let meta = std::fs::metadata(project.path())?;
    Ok(format!(
        "{} {} {synced:?} {}\n",
        meta.dev(),
        meta.ino(),
        project.path().display()
    ))
}

/// Makes sure that the user agrees to `project`, asking them if need be. `question` is the chat
/// panel's token, if it is there, and `store` the conversation's.
///
/// # Errors
/// A sentence for the user if they do not, or cannot be asked.
pub async fn ensure(
    project: &Project,
    around: &Surroundings,
    store: &SessionStore,
    supervisor: &Path,
    question: Option<String>,
) -> Result<(), String> {
    let Trust::Ask(synced) = judge(project, around) else {
        return Ok(());
    };
    let question = question.ok_or(IN_TERMINAL)?;
    let subject = subject(project, synced).map_err(|e| e.to_string())?;
    let file = store.dir().join(FILE);
    if std::fs::read_to_string(&file).is_ok_and(|known| known == subject) {
        return Ok(());
    }
    let call = use_folder(project, synced)?;
    let answer = trellis_client::actions::ask_user(supervisor, question, call.clone())
        .await
        .map_err(|e| e.message)?;
    if answer != Some(call) {
        return Err(format!(
            "without your yes the AI does not work in {}",
            project.path().display()
        ));
    }
    write_private(&file, subject.as_bytes()).map_err(|e| e.to_string())
}

/// Forgets the yes of the conversation in `store`.
///
/// # Errors
/// The I/O error if it exists and cannot be removed.
pub fn forget(store: &SessionStore) -> std::io::Result<()> {
    match std::fs::remove_file(store.dir().join(FILE)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
