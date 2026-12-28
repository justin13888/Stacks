//! The lists of a linked user that a Beam server shows them. The operation is
//! signed, like those of [`peers`](crate::peers).

use std::sync::Arc;

use kynos::middleware::catch_panic::Propagate;
use kynos::middleware::stack::Cons;
use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::library::EntryPosition;
use stacks_core::links::{LinkRefusal, Links};
use stacks_core::peers::Peers;
use stacks_core::streaming::beam;
use stacks_core::streaming::lists::{ORDER, SharedList, shared_list};
use stacks_link::wire::{LinkListKind, LinkListPage, LinkListQuery};

use crate::app::{App, Settings};
use crate::page::{self, InvalidCursor, PageParams};
use crate::peers::{LinkRefused, Signatures, SignedBy};
use crate::problem::Internal;
use crate::security::SignedPeer;

/// Lists that Beam servers show.
#[derive(Tag)]
#[tag(
    name = "peer-lists",
    description = "The lists of a linked user that a Beam server shows them, signed with its link keys (docs/peer-protocol.md)."
)]
pub struct PeerLists;

/// What reading a linked user's list can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
pub enum ReadPeerListError {
    #[error(transparent)]
    #[problem(transparent)]
    InvalidCursor(#[from] InvalidCursor),
    #[error(transparent)]
    #[problem(transparent)]
    Link(#[from] LinkRefused),
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

impl From<LinkRefusal> for ReadPeerListError {
    fn from(e: LinkRefusal) -> Self {
        match e {
            LinkRefusal::Ended => LinkRefused::LinkEnded.into(),
            LinkRefusal::Suspended => LinkRefused::LinkSuspended.into(),
            LinkRefusal::Db(e) => Internal::log(e).into(),
        }
    }
}

/// Where a list continues: the list, and the position of the last title sent.
#[derive(Debug, Serialize, Deserialize)]
struct ListCursor {
    list: LinkListKind,
    after: EntryPosition,
}

/// Read a page of a linked user's planned titles or favourites.
///
/// The title the user added last comes first. Titles they deleted or blocked
/// are left out, and nothing else about the user is said.
#[kynos::get("/peer/list", operation_id = "readPeerList")]
async fn read_peer_list(
    Auth(_head): SignedPeer,
    Query(query): Query<LinkListQuery>,
    Inject(db): Inject<DatabaseConnection>,
    Inject(peers): Inject<Arc<Peers>>,
    Inject(settings): Inject<Arc<Settings>>,
    SignedBy { peer }: SignedBy,
) -> Result<Json<LinkListPage>, ReadPeerListError> {
    let link = Links::new(db.clone(), peers)
        .of_peer(&peer, query.link)
        .await?;
    let paging = PageParams {
        cursor: query.cursor,
        limit: query.limit,
    };
    let after = match paging.after::<ListCursor>()? {
        None => None,
        Some(c) if c.list == query.list && c.after.sort() == ORDER => Some(c.after),
        Some(_) => return Err(InvalidCursor.into()),
    };
    let list = match query.list {
        LinkListKind::Planned => SharedList::Planned,
        LinkListKind::Favourites => SharedList::Favourites,
    };
    let limit = u64::from(paging.limit());
    let window = shared_list(&db, link.user_id, list, after.as_ref(), limit)
        .await
        .map_err(Internal::from)?;
    let items = window.titles.into_iter().map(|title| {
        let url = format!("{}/titles/{}", settings.web_origin, title.id);
        beam::wire_item(title, url)
    });
    Ok(Json(LinkListPage {
        items: items.collect(),
        next_cursor: window.next.map(|after| {
            page::encode(&ListCursor {
                list: query.list,
                after,
            })
        }),
    }))
}

pub(crate) fn group() -> Group<App, Propagate, Cons<Signatures, ()>> {
    Group::new("/")
        .tag::<PeerLists>()
        .intercept(Signatures)
        .mount(kynos::routes![read_peer_list])
}
