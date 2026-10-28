use super::*;

#[test]
fn request_encoders_use_form_encoding_without_mutating_base64() {
    assert_eq!(
        encode_level_list_request(2),
        Ok("page=2&withThumbnails=FALSE".into())
    );
    assert_eq!(
        encode_level_request("KysrPQ=="),
        Ok("levelName=KysrPQ%3D%3D".into())
    );
    assert_eq!(
        encode_level_request("++//"),
        Ok("levelName=%2B%2B%2F%2F".into())
    );
    assert_eq!(
        encode_level_list_request(0),
        Err(CustomMapError::InvalidPage)
    );
}

#[test]
fn listing_parses_empty_and_paginated_real_contract_responses() {
    assert_eq!(
        parse_level_list(b"hasMoreLevels=0"),
        Ok(LevelList {
            entries: Vec::new(),
            has_more_levels: false,
        })
    );
    let parsed = parse_level_list(
            b"levelId=++//&levelAuthor=QSs9&levelRating=2\\levelId=YWJjZA==&levelAuthor=&levelDownloads=4\\hasMoreLevels=1",
        )
        .unwrap();
    assert!(parsed.has_more_levels);
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].encoded_id, "++//");
    assert_eq!(parsed.entries[0].encoded_author, "QSs9");
    assert_eq!(parsed.entries[1].encoded_author, "");
}

#[test]
fn listing_rejects_duplicate_or_malformed_fields_ids_and_trailers() {
    assert_eq!(
        parse_level_list(b"levelId=YWJj&levelId=ZGVm&levelAuthor=QQ==\\hasMoreLevels=0"),
        Err(CustomMapError::DuplicateField)
    );
    assert_eq!(
        parse_level_list(
            b"levelId=YWJj&levelAuthor=QQ==\\levelId=YWJj&levelAuthor=Qg==\\hasMoreLevels=0"
        ),
        Err(CustomMapError::DuplicateIdentifier)
    );
    assert_eq!(
        parse_level_list(b"levelId=bad%2B&levelAuthor=QQ==\\hasMoreLevels=0"),
        Err(CustomMapError::InvalidIdentifier)
    );
    assert_eq!(
        parse_level_list(b"hasMoreLevels=2"),
        Err(CustomMapError::InvalidTrailer)
    );
    assert_eq!(
        parse_level_list(b"levelId=YWJj&levelAuthor=QQ==\\"),
        Err(CustomMapError::InvalidTrailer)
    );
}

#[test]
fn listing_rejects_oversize_responses_and_more_than_one_server_page() {
    assert_eq!(
        parse_level_list(&vec![b'x'; MAX_LIST_RESPONSE_BYTES + 1]),
        Err(CustomMapError::ResponseTooLarge)
    );
    let entries = (0..=MAX_LIST_ENTRIES)
        .map(|index| format!("levelId=AAAA{index:04}&levelAuthor=QQ=="))
        .collect::<Vec<_>>();
    let response = format!("{}\\hasMoreLevels=1", entries.join("\\"));
    assert_eq!(
        parse_level_list(response.as_bytes()),
        Err(CustomMapError::TooManyEntries)
    );
}

#[test]
fn level_response_preserves_raw_csv_bytes_without_approving_them() {
    let body = b"authorGhostData=ghost+one&authorGhostCosmetics=skin=blue+one&levelData=metadata,name=one&two+three%25\nstartLine,0,1";
    let parsed = parse_level_response(body).unwrap();
    assert_eq!(parsed.author_ghost_data, b"ghost+one");
    assert_eq!(parsed.author_ghost_cosmetics, b"skin=blue+one");
    assert_eq!(
        parsed.level_data,
        b"metadata,name=one&two+three%25\nstartLine,0,1"
    );
}
