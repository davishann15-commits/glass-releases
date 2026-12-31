//! Persisted GraphQL definitions extracted from Spotify web player bundle
//! (web-player bundle, 2026-12-19). These hashes are accepted by api-partner
//! pathfinder with the desktop/device bearer token and cover library, playlist,
//! follow and profile operations that the desktop xpui calls through native
//! Esperanto protobuf services.

#[derive(Debug, Clone, Copy)]
pub struct WebGraphqlDef {
    pub name: &'static str,
    pub op: &'static str,
    pub hash: &'static str,
}

pub static WEB_DEFS: &[WebGraphqlDef] = &[
        WebGraphqlDef { name: "SetItemsStateInWhatsNewFeed", op: "mutation", hash: "d889c8c936ab192af8ced595427f5ba2acdf63478fdc0a181c8d477f8322630e" },
        WebGraphqlDef { name: "accountAttributes", op: "query", hash: "be4ce359daee01463ddb8e77536220e108e3d28105e12199f244d7a5954e9d14" },
        WebGraphqlDef { name: "addComment", op: "mutation", hash: "504a54dcb144fc345869c93887152f53450bd41298b6edb57d9e3b1c5aae92e6" },
        WebGraphqlDef { name: "addCommentReaction", op: "mutation", hash: "0af9821ff5cc680412c61c470d55493fe26e6cf938101a93b18c7cc8e5590acb" },
        WebGraphqlDef { name: "addCommentReply", op: "mutation", hash: "d4046f61457dad19e9315f8829a92e6d162592729d08ed0f9fe70f4c04cd09ae" },
        WebGraphqlDef { name: "addToLibrary", op: "mutation", hash: "896ebcb47815681340860d121cb5d494e157e2a78d3950385cd54e0393c67148" },
        WebGraphqlDef { name: "addToPlaylist", op: "mutation", hash: "b907ad6b088d5bf7680fa81198996d58398c2d55dfcdf59fcc959e0be98a418a" },
        WebGraphqlDef { name: "applyCurations", op: "mutation", hash: "05b739a3a73091c213385233b9d3ed8a857c2ca29d2eebadb3d04ed12e288697" },
        WebGraphqlDef { name: "applyCurationsV2", op: "mutation", hash: "8d106cadf80dbe8dfaf62746b254b8e90aff782ba50c14a3c451b528b527a382" },
        WebGraphqlDef { name: "areEntitiesInLibrary", op: "query", hash: "134337999233cc6fdd6b1e6dbf94841409f04a946c5c7b744b09ba0dfe5a85ed" },
        WebGraphqlDef { name: "assistedCurationSearch", op: "query", hash: "f78953bf9207d73493c27284103f5aeb6e728876d5793851bf79bc706127ff70" },
        WebGraphqlDef { name: "assistedCurationSearchAlbum", op: "query", hash: "e33489c81fdab1986d8b785fb9bf13993a2d5ff171190c575963f97e525870fe" },
        WebGraphqlDef { name: "assistedCurationSearchArtist", op: "query", hash: "a562324cea8976b4d51f08cee971bb180ce9279c947d27e0814675220b160cf7" },
        WebGraphqlDef { name: "canvas", op: "query", hash: "575138ab27cd5c1b3e54da54d0a7cc8d85485402de26340c2145f0f6bb5e7a9f" },
        WebGraphqlDef { name: "centralisedStatePlayerOptions", op: "query", hash: "e2dcfcab470854d4d1c7cb1a851438f14fe0a94d57db7f0b9dde492559d5395d" },
        WebGraphqlDef { name: "changeAttributes", op: "mutation", hash: "c51f514c143b5a4ff830bb2e85c3bef7441814ae4e3392a671f476c903c487ac" },
        WebGraphqlDef { name: "curateItems", op: "mutation", hash: "7ec153d699355ef54da22366723b66b11aae0c288b166dc6813b70ac91901af1" },
        WebGraphqlDef { name: "decorateContextEpisodesOrChapters", op: "query", hash: "383de00240775c39a6afe0b1055dc562b2a3930894201f9762f3fc32a74971c7" },
        WebGraphqlDef { name: "decorateContextTracks", op: "query", hash: "383de00240775c39a6afe0b1055dc562b2a3930894201f9762f3fc32a74971c7" },
        WebGraphqlDef { name: "decorateQueuedByUsers", op: "query", hash: "33fe7085b4a9dde404955eeee4f8f93aa7a8e55028058354bc707727d8a7890d" },
        WebGraphqlDef { name: "deleteComment", op: "mutation", hash: "9ecb2804fc1c8f85f8112ffc962b038a31a1c63d59bcf8b5fb23cb2765b8b6d9" },
        WebGraphqlDef { name: "deleteCommentReaction", op: "mutation", hash: "b93a40eaa470fcaaa886352e3268e3e5c6e303e11e8b849490e98ba158796cca" },
        WebGraphqlDef { name: "deleteCommentReply", op: "mutation", hash: "5cef2a525100a08976bf6079771d5b88b1ec8b0fe5eee402185a7449e53d494c" },
        WebGraphqlDef { name: "editablePlaylists", op: "query", hash: "d5c4b8096437dcc2ac9528c91dfcd299e35b747cda2f8f75d28f41f49c5092ba" },
        WebGraphqlDef { name: "episodeSponsoredContent", op: "query", hash: "a5c1fe722b60c29ad247ea3df57ace52043382a7f080d525f58745db78a42618" },
        WebGraphqlDef { name: "fetchEntitiesForRecentlyPlayed", op: "query", hash: "cf5d2e94ffd82788470788ae1f6090cc3e9e774fb8fd383580634c6e6f50f7be" },
        WebGraphqlDef { name: "fetchExtractedColors", op: "query", hash: "36e90fcaea00d47c695fce31874efeb2519b97d4cd0ee1abfb4f8dc9348596ea" },
        WebGraphqlDef { name: "fetchLibraryTracks", op: "query", hash: "087278b20b743578a6262c2b0b4bcd20d879c503cc359a2285baf083ef944240" },
        WebGraphqlDef { name: "fetchPlaylist", op: "query", hash: "9d10e82a075b6d371a5a8161fc8b1b802ca55971d52bb79d127a0251a432c57e" },
        WebGraphqlDef { name: "fetchPlaylistContents", op: "query", hash: "9d10e82a075b6d371a5a8161fc8b1b802ca55971d52bb79d127a0251a432c57e" },
        WebGraphqlDef { name: "fetchPlaylistMetadata", op: "query", hash: "9d10e82a075b6d371a5a8161fc8b1b802ca55971d52bb79d127a0251a432c57e" },
        WebGraphqlDef { name: "followUsers", op: "mutation", hash: "c00e0cb6c7766e7230fc256cf4fe07aec63b53d1160a323940fce7b664e95596" },
        WebGraphqlDef { name: "getAlbum", op: "query", hash: "0b6ce3511e1b02e4a40fa95440f992acbe85080eb308af9194322d708fc1914f" },
        WebGraphqlDef { name: "getAlbumNameAndTracks", op: "query", hash: "8628ad33de3267d7bef516c76a746979a5f98891a2c9eaff3dfec828abdcd983" },
        WebGraphqlDef { name: "getArtistNameAndTracks", op: "query", hash: "0adaf1a1a8a94c7ed095639c4d9456d2b1cfac16ac511d5dd2b01b6dd89f748a" },
        WebGraphqlDef { name: "getCommentsForEntity", op: "query", hash: "5075cb710c32d369eb5b67f6abdfd11a48d58214795064181a7da830b5fc84b6" },
        WebGraphqlDef { name: "getDynamicColors", op: "query", hash: "f0f112945d6d745bd8ff790317bbf8d310036da75df33130490e9d6dc96c59d9" },
        WebGraphqlDef { name: "getDynamicColorsByUris", op: "query", hash: "f0f112945d6d745bd8ff790317bbf8d310036da75df33130490e9d6dc96c59d9" },
        WebGraphqlDef { name: "getEpisodeName", op: "query", hash: "508f9db2e7dc340c338950dc67a6045ee1406703646f23b760986fa689c239b1" },
        WebGraphqlDef { name: "getEpisodeOrChapter", op: "query", hash: "ba44ed60ac53e1dee63e6a9afd961ed14ecfd222fe5a1c0d8864172be1508266" },
        WebGraphqlDef { name: "getLists", op: "query", hash: "130589ef0ac5ffc096b08ab11c031292812f91620665af1a339112ca3016c5c1" },
        WebGraphqlDef { name: "getListsContents", op: "query", hash: "130589ef0ac5ffc096b08ab11c031292812f91620665af1a339112ca3016c5c1" },
        WebGraphqlDef { name: "getListsMetadata", op: "query", hash: "130589ef0ac5ffc096b08ab11c031292812f91620665af1a339112ca3016c5c1" },
        WebGraphqlDef { name: "getPodcastOrBookName", op: "query", hash: "631676b4cf1eb7c93d1133e3f1f17e5bfe8d6a5e2fb9560148bac61f1531f267" },
        WebGraphqlDef { name: "getReactions", op: "query", hash: "0d209bf9507779887fe2b3032d1afd8f35de8425b01aead094698ff1abecda71" },
        WebGraphqlDef { name: "getReplies", op: "query", hash: "4c45f55fdfd691e08ad983d5c914baf5581824a81b2da1cdb8a9dad747c012bf" },
        WebGraphqlDef { name: "getTrack", op: "query", hash: "e7b1bf4e95cb3d733d48b442f93006e9712fd504e8b88d7a82e6e3bac9306a6b" },
        WebGraphqlDef { name: "getTrackName", op: "query", hash: "3dee761788854e8dd9239e13ce0d712da031fb8c2036f096a1c765062b410660" },
        WebGraphqlDef { name: "getVideoTrackAssociatedAlbum", op: "query", hash: "e9ecdc49f7777062fc841415262d47c3927e09ab6e6845b420a373caec602812" },
        WebGraphqlDef { name: "home", op: "query", hash: "b15801631eddd11480e2ffff75f2e7e68678c3f2fa4e9893829ee6b7dff1ff0b" },
        WebGraphqlDef { name: "homePinnedSections", op: "query", hash: "b15801631eddd11480e2ffff75f2e7e68678c3f2fa4e9893829ee6b7dff1ff0b" },
        WebGraphqlDef { name: "homeSection", op: "query", hash: "b15801631eddd11480e2ffff75f2e7e68678c3f2fa4e9893829ee6b7dff1ff0b" },
        WebGraphqlDef { name: "isCurated", op: "query", hash: "e4ed1f91a2cc5415befedb85acf8671dc1a4bf3ca1a5b945a6386101a22e28a6" },
        WebGraphqlDef { name: "isCuratedEntities", op: "query", hash: "af6bb0d2691f78f9169e1ba2dfed34a414bb4994e858f81487d6a26b95280566" },
        WebGraphqlDef { name: "isFollowingUsers", op: "query", hash: "c00e0cb6c7766e7230fc256cf4fe07aec63b53d1160a323940fce7b664e95596" },
        WebGraphqlDef { name: "libraryV3", op: "query", hash: "83c39c86ce0bd2f045ba068154ef1bf7a75483951fa1c7f1bf28a77b9540f38c" },
        WebGraphqlDef { name: "moveItemsInPlaylist", op: "mutation", hash: "b907ad6b088d5bf7680fa81198996d58398c2d55dfcdf59fcc959e0be98a418a" },
        WebGraphqlDef { name: "npvPageContent", op: "query", hash: "6e58365b05723c3f917b0df611cbd11dae31d36cc3e71a8dd73d72300b663b46" },
        WebGraphqlDef { name: "npvV2TrackSupplementalSections", op: "query", hash: "c6872e5de609e2ef41dac4d652de4f4b89a372dfbedb147d675043fb2c34d065" },
        WebGraphqlDef { name: "pinLibraryItem", op: "mutation", hash: "896ebcb47815681340860d121cb5d494e157e2a78d3950385cd54e0393c67148" },
        WebGraphqlDef { name: "playlistPermissions", op: "query", hash: "e43d1d35f231cf289c23c9d9c489f4a4f502e4eda09839c530608f107b6556b8" },
        WebGraphqlDef { name: "profileAttributes", op: "query", hash: "08ffb4730af3746e04a8301396f20875dbbce10c75243803091a9274eacc8ac0" },
        WebGraphqlDef { name: "queryAlbumTrackUris", op: "query", hash: "a2a17981f8439ca1798f56260277d9d7800ec0ca7040053b564e0f975d8aa344" },
        WebGraphqlDef { name: "queryAlbumTracks", op: "query", hash: "0b6ce3511e1b02e4a40fa95440f992acbe85080eb308af9194322d708fc1914f" },
        WebGraphqlDef { name: "queryArtistOverview", op: "query", hash: "eafb1620d783ece118e72fbfede2b0064483e029d3c1aafafa1c2de0e25a89e7" },
        WebGraphqlDef { name: "queryBookChapters", op: "query", hash: "8f342d1c624755901657fa65cbb80dd3bacbcca2f6d802f570ae3269d59a403e" },
        WebGraphqlDef { name: "queryNpvArtist", op: "query", hash: "79984b3f170e702f3bcb165fd9a615909969bf765c16d5cbed2a85ee8cc5abfa" },
        WebGraphqlDef { name: "queryNpvEpisode", op: "query", hash: "5704293e4a52b987c87bc11afe210aaca52813405c85ff8d0632e7587ebc6e18" },
        WebGraphqlDef { name: "queryPodcastEpisodes", op: "query", hash: "3539d746cf882f3909660de40b4ef472b3f5893a0761d617c282541de5d412c5" },
        WebGraphqlDef { name: "queryShowMetadataV2", op: "query", hash: "7bf63b90dd8f0390e0973bf9ad40ee340732153ee45d942d251183aaa35d4714" },
        WebGraphqlDef { name: "queryTrackArtists", op: "query", hash: "ee2b038198f5e62c679c3996584d9249bbee55fe69fc212271c56492a022c798" },
        WebGraphqlDef { name: "queryWhatsNewFeed", op: "query", hash: "d889c8c936ab192af8ced595427f5ba2acdf63478fdc0a181c8d477f8322630e" },
        WebGraphqlDef { name: "recentSearches", op: "query", hash: "167ce429fb79589360d2f75a6f63eb71a08a68c8cf833f70ec291742e01cb4cc" },
        WebGraphqlDef { name: "recents", op: "query", hash: "94be830be40f0f3759ef83a4ea6e4dd1bef1f6108f7502c11ee1fa7fb1bb1658" },
        WebGraphqlDef { name: "removeFromLibrary", op: "mutation", hash: "896ebcb47815681340860d121cb5d494e157e2a78d3950385cd54e0393c67148" },
        WebGraphqlDef { name: "removeFromPlaylist", op: "mutation", hash: "b907ad6b088d5bf7680fa81198996d58398c2d55dfcdf59fcc959e0be98a418a" },
        WebGraphqlDef { name: "removeRecentSearches", op: "mutation", hash: "167ce429fb79589360d2f75a6f63eb71a08a68c8cf833f70ec291742e01cb4cc" },
        WebGraphqlDef { name: "saveRecentSearches", op: "mutation", hash: "167ce429fb79589360d2f75a6f63eb71a08a68c8cf833f70ec291742e01cb4cc" },
        WebGraphqlDef { name: "searchSuggestions", op: "query", hash: "384b40abf8539c17d0627bc004f87b92b98bead65ff7173f68895633c66b1c06" },
        WebGraphqlDef { name: "seoRecommendedTrackPlaylistDesktop", op: "query", hash: "2121830f81030dea46648d65a05c430cd822f08db6aaa18c7f35cc9b93c22396" },
        WebGraphqlDef { name: "similarAlbumsBasedOnThisTrack", op: "query", hash: "1d1f93a737498adca2c892c73af87fc0b052afe4e1a33c989540c32413dfae17" },
        WebGraphqlDef { name: "smartShuffle", op: "query", hash: "3384085be84fbf2f855b024f99bc06cded1c0fd71af3a8fb8abb84e9656faba2" },
        WebGraphqlDef { name: "unfollowUsers", op: "mutation", hash: "c00e0cb6c7766e7230fc256cf4fe07aec63b53d1160a323940fce7b664e95596" },
        WebGraphqlDef { name: "userTopContent", op: "query", hash: "61b7353d3625780022dbc63d459eb64cd609e7e5e2a820f9160d65030efe2e15" },
        WebGraphqlDef { name: "unpinLibraryItem", op: "mutation", hash: "896ebcb47815681340860d121cb5d494e157e2a78d3950385cd54e0393c67148" },
        WebGraphqlDef { name: "whatsNewFeedNewItems", op: "query", hash: "d889c8c936ab192af8ced595427f5ba2acdf63478fdc0a181c8d477f8322630e" },
];

pub fn find(name: &str) -> Option<&'static WebGraphqlDef> {
    WEB_DEFS.iter().find(|d| d.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_web_operations_are_present() {
        for (name, op) in [
            ("addToLibrary", "mutation"),
            ("removeFromLibrary", "mutation"),
            ("areEntitiesInLibrary", "query"),
            ("fetchLibraryTracks", "query"),
            ("fetchPlaylist", "query"),
            ("libraryV3", "query"),
            ("addToPlaylist", "mutation"),
            ("removeFromPlaylist", "mutation"),
            ("moveItemsInPlaylist", "mutation"),
            ("followUsers", "mutation"),
            ("profileAttributes", "query"),
            ("userTopContent", "query"),
        ] {
            let def = find(name).unwrap_or_else(|| panic!("missing web operation {name}"));
            assert_eq!(def.op, op);
            assert_eq!(def.hash.len(), 64);
        }
        assert!(WEB_DEFS.len() >= 80);
    }
}
