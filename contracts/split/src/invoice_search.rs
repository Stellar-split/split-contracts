//! Advanced invoice search for issue #1321.
//!
//! Provides a heap-free, fixed-capacity search engine over indexed invoice
//! records. Records are scanned linearly, filtered by an `InvoiceSearchFilter`,
//! scored for ranking, sorted by score (descending) with `invoice_id` as a
//! tie-break, and returned as a paginated slice.

#![allow(clippy::too_many_arguments)]

/// Maximum number of records the search index can hold.
pub const MAX_SEARCH_RECORDS: usize = 128;

/// Maximum number of results returned in a single page.
pub const MAX_PAGE_LIMIT: usize = 50;

/// Maximum length of a free-text query string.
pub const MAX_QUERY_LEN: usize = 64;

/// Maximum length of a metadata/tag string.
pub const MAX_METADATA_LEN: usize = 64;

/// Maximum length of a creator identifier.
pub const MAX_CREATOR_LEN: usize = 64;

/// Maximum number of tags per record.
pub const MAX_TAGS: usize = 8;

/// Fixed-capacity byte string used for heap-free text storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedString<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> FixedString<N> {
    /// Creates an empty string.
    pub const fn empty() -> Self {
        Self {
            bytes: [0u8; N],
            len: 0,
        }
    }

    /// Creates a string from a byte slice, truncating if it exceeds capacity.
    pub fn from_str_truncated(s: &str) -> Self {
        let mut out = Self::empty();
        let src = s.as_bytes();
        let n = if src.len() > N { N } else { src.len() };
        let mut i = 0;
        while i < n {
            out.bytes[i] = src[i];
            i += 1;
        }
        out.len = n;
        out
    }

    /// Returns the stored bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// Returns the length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns true if the string is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns true if this string equals `other` (case-insensitive ASCII).
    pub fn eq_ignore_case(&self, other: &Self) -> bool {
        if self.len != other.len {
            return false;
        }
        let mut i = 0;
        while i < self.len {
            if !self.bytes[i].eq_ignore_ascii_case(&other.bytes[i]) {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Returns true if this string contains `needle` (case-insensitive ASCII).
    pub fn contains_ignore_case(&self, needle: &Self) -> bool {
        if needle.len == 0 {
            return true;
        }
        if needle.len > self.len {
            return false;
        }
        let mut start = 0;
        while start + needle.len <= self.len {
            let mut matched = true;
            let mut j = 0;
            while j < needle.len {
                if !self.bytes[start + j].eq_ignore_ascii_case(&needle.bytes[j]) {
                    matched = false;
                    break;
                }
                j += 1;
            }
            if matched {
                return true;
            }
            start += 1;
        }
        false
    }
}

/// Invoice status used for filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvoiceStatus {
    Draft,
    Pending,
    Paid,
    Cancelled,
    Overdue,
}

impl InvoiceStatus {
    /// Parses a status from a case-insensitive string.
    pub fn from_str_ignore_case(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("draft") {
            Some(Self::Draft)
        } else if s.eq_ignore_ascii_case("pending") {
            Some(Self::Pending)
        } else if s.eq_ignore_ascii_case("paid") {
            Some(Self::Paid)
        } else if s.eq_ignore_ascii_case("cancelled") || s.eq_ignore_ascii_case("canceled") {
            Some(Self::Cancelled)
        } else if s.eq_ignore_ascii_case("overdue") {
            Some(Self::Overdue)
        } else {
            None
        }
    }

    /// Returns the canonical lowercase name of the status.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Pending => "pending",
            Self::Paid => "paid",
            Self::Cancelled => "cancelled",
            Self::Overdue => "overdue",
        }
    }
}

/// A single indexed invoice record.
#[derive(Clone, Debug)]
pub struct InvoiceSearchRecord {
    pub invoice_id: u64,
    pub creator: FixedString<MAX_CREATOR_LEN>,
    pub status: InvoiceStatus,
    pub amount: i128,
    pub created_at: u64,
    pub metadata: FixedString<MAX_METADATA_LEN>,
    pub tags: [FixedString<MAX_METADATA_LEN>; MAX_TAGS],
    pub tag_count: usize,
}

impl InvoiceSearchRecord {
    /// Creates a new record with empty metadata and tags.
    pub fn new(
        invoice_id: u64,
        creator: &str,
        status: InvoiceStatus,
        amount: i128,
        created_at: u64,
    ) -> Self {
        Self {
            invoice_id,
            creator: FixedString::from_str_truncated(creator),
            status,
            amount,
            created_at,
            metadata: FixedString::empty(),
            tags: [FixedString::empty(); MAX_TAGS],
            tag_count: 0,
        }
    }

    /// Sets the metadata string.
    pub fn with_metadata(mut self, metadata: &str) -> Self {
        self.metadata = FixedString::from_str_truncated(metadata);
        self
    }

    /// Adds a tag, ignoring extras beyond `MAX_TAGS`.
    pub fn with_tag(mut self, tag: &str) -> Self {
        if self.tag_count < MAX_TAGS {
            self.tags[self.tag_count] = FixedString::from_str_truncated(tag);
            self.tag_count += 1;
        }
        self
    }

    /// Returns the tags slice.
    pub fn tags(&self) -> &[FixedString<MAX_METADATA_LEN>] {
        &self.tags[..self.tag_count]
    }
}

/// Filter criteria applied to invoice records.
#[derive(Clone, Debug)]
pub struct InvoiceSearchFilter {
    pub creator: Option<FixedString<MAX_CREATOR_LEN>>,
    pub status: Option<InvoiceStatus>,
    pub min_amount: Option<i128>,
    pub max_amount: Option<i128>,
    pub min_date: Option<u64>,
    pub max_date: Option<u64>,
    pub metadata_substring: Option<FixedString<MAX_METADATA_LEN>>,
    pub tag: Option<FixedString<MAX_METADATA_LEN>>,
}

impl InvoiceSearchFilter {
    /// Creates an empty filter that matches everything.
    pub fn new() -> Self {
        Self {
            creator: None,
            status: None,
            min_amount: None,
            max_amount: None,
            min_date: None,
            max_date: None,
            metadata_substring: None,
            tag: None,
        }
    }

    /// Sets the creator filter.
    pub fn with_creator(mut self, creator: &str) -> Self {
        self.creator = Some(FixedString::from_str_truncated(creator));
        self
    }

    /// Sets the status filter.
    pub fn with_status(mut self, status: InvoiceStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// Sets the minimum amount (inclusive).
    pub fn with_min_amount(mut self, amount: i128) -> Self {
        self.min_amount = Some(amount);
        self
    }

    /// Sets the maximum amount (inclusive).
    pub fn with_max_amount(mut self, amount: i128) -> Self {
        self.max_amount = Some(amount);
        self
    }

    /// Sets the minimum creation date (inclusive).
    pub fn with_min_date(mut self, date: u64) -> Self {
        self.min_date = Some(date);
        self
    }

    /// Sets the maximum creation date (inclusive).
    pub fn with_max_date(mut self, date: u64) -> Self {
        self.max_date = Some(date);
        self
    }

    /// Sets the metadata substring filter.
    pub fn with_metadata_substring(mut self, substring: &str) -> Self {
        self.metadata_substring = Some(FixedString::from_str_truncated(substring));
        self
    }

    /// Sets the tag filter.
    pub fn with_tag(mut self, tag: &str) -> Self {
        self.tag = Some(FixedString::from_str_truncated(tag));
        self
    }

    /// Returns true if the record satisfies all filter criteria.
    pub fn matches(&self, record: &InvoiceSearchRecord) -> bool {
        if let Some(creator) = &self.creator {
            if !record.creator.eq_ignore_case(creator) {
                return false;
            }
        }
        if let Some(status) = self.status {
            if record.status != status {
                return false;
            }
        }
        if let Some(min_amount) = self.min_amount {
            if record.amount < min_amount {
                return false;
            }
        }
        if let Some(max_amount) = self.max_amount {
            if record.amount > max_amount {
                return false;
            }
        }
        if let Some(min_date) = self.min_date {
            if record.created_at < min_date {
                return false;
            }
        }
        if let Some(max_date) = self.max_date {
            if record.created_at > max_date {
                return false;
            }
        }
        if let Some(substring) = &self.metadata_substring {
            if !record.metadata.contains_ignore_case(substring) {
                return false;
            }
        }
        if let Some(tag) = &self.tag {
            let mut found = false;
            let mut i = 0;
            while i < record.tag_count {
                if record.tags[i].eq_ignore_case(tag) {
                    found = true;
                    break;
                }
                i += 1;
            }
            if !found {
                return false;
            }
        }
        true
    }
}

impl Default for InvoiceSearchFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// Free-text search query.
#[derive(Clone, Debug)]
pub struct SearchQuery {
    pub text: FixedString<MAX_QUERY_LEN>,
}

impl SearchQuery {
    /// Creates a query from a string, truncating if necessary.
    pub fn new(text: &str) -> Self {
        Self {
            text: FixedString::from_str_truncated(text),
        }
    }

    /// Creates an empty query that matches all records.
    pub fn empty() -> Self {
        Self {
            text: FixedString::empty(),
        }
    }

    /// Returns true if the query has no text.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// Pagination parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pagination {
    pub offset: usize,
    pub limit: usize,
}

impl Pagination {
    /// Creates pagination parameters, clamping `limit` to `MAX_PAGE_LIMIT`.
    pub fn new(offset: usize, limit: usize) -> Self {
        let clamped = if limit > MAX_PAGE_LIMIT {
            MAX_PAGE_LIMIT
        } else {
            limit
        };
        Self {
            offset,
            limit: clamped,
        }
    }

    /// Returns the effective limit (clamped to `MAX_PAGE_LIMIT`).
    pub fn effective_limit(&self) -> usize {
        if self.limit > MAX_PAGE_LIMIT {
            MAX_PAGE_LIMIT
        } else {
            self.limit
        }
    }
}

impl Default for Pagination {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: 10,
        }
    }
}

/// A scored search hit.
#[derive(Clone, Debug)]
pub struct SearchHit {
    pub invoice_id: u64,
    pub score: u32,
}

/// Result of a paginated search.
#[derive(Clone, Debug)]
pub struct SearchResult {
    pub hits: [SearchHit; MAX_PAGE_LIMIT],
    pub hit_count: usize,
    pub total: usize,
    pub has_more: bool,
}

impl SearchResult {
    /// Returns the hits slice.
    pub fn hits(&self) -> &[SearchHit] {
        &self.hits[..self.hit_count]
    }
}

/// Scoring weights for ranking.
pub const SCORE_EXACT_TAG: u32 = 100;
pub const SCORE_EXACT_METADATA: u32 = 90;
pub const SCORE_METADATA_SUBSTRING: u32 = 60;
pub const SCORE_TAG_SUBSTRING: u32 = 50;
pub const SCORE_CREATOR_MATCH: u32 = 40;
pub const SCORE_STATUS_MATCH: u32 = 30;
pub const SCORE_INVOICE_ID_MATCH: u32 = 20;

/// Computes the relevance score of a record for a query.
///
/// Ranking: exact metadata/tag match > substring match > creator/status match.
/// An empty query yields a base score of 0 so all matching records are ranked
/// by `invoice_id` only.
pub fn score_record(record: &InvoiceSearchRecord, query: &SearchQuery) -> u32 {
    if query.is_empty() {
        return 0;
    }

    let q = &query.text;
    let mut score: u32 = 0;

    // Exact metadata match.
    if record.metadata.eq_ignore_case(q) {
        score = score.saturating_add(SCORE_EXACT_METADATA);
    } else if record.metadata.contains_ignore_case(q) {
        score = score.saturating_add(SCORE_METADATA_SUBSTRING);
    }

    // Tag matches.
    let mut i = 0;
    while i < record.tag_count {
        let tag = &record.tags[i];
        if tag.eq_ignore_case(q) {
            score = score.saturating_add(SCORE_EXACT_TAG);
        } else if tag.contains_ignore_case(q) {
            score = score.saturating_add(SCORE_TAG_SUBSTRING);
        }
        i += 1;
    }

    // Creator match.
    if record.creator.eq_ignore_case(q) {
        score = score.saturating_add(SCORE_CREATOR_MATCH);
    } else if record.creator.contains_ignore_case(q) {
        score = score.saturating_add(SCORE_CREATOR_MATCH / 2);
    }

    // Status match.
    let status_str = FixedString::<MAX_QUERY_LEN>::from_str_truncated(record.status.as_str());
    if status_str.eq_ignore_case(q) {
        score = score.saturating_add(SCORE_STATUS_MATCH);
    }

    // Invoice id match (decimal representation).
    let id_str = format_u64(record.invoice_id);
    if id_str.eq_ignore_case(q) {
        score = score.saturating_add(SCORE_INVOICE_ID_MATCH);
    }

    score
}

/// Formats a u64 into a fixed-capacity string without heap allocation.
fn format_u64(mut value: u64) -> FixedString<MAX_QUERY_LEN> {
    let mut buf = [0u8; MAX_QUERY_LEN];
    let mut len = 0usize;
    if value == 0 {
        buf[0] = b'0';
        len = 1;
    } else {
        let mut digits = [0u8; 20];
        let mut dlen = 0usize;
        while value > 0 {
            digits[dlen] = b'0' + (value % 10) as u8;
            value /= 10;
            dlen += 1;
        }
        let mut i = 0;
        while i < dlen && len < MAX_QUERY_LEN {
            buf[len] = digits[dlen - 1 - i];
            len += 1;
            i += 1;
        }
    }
    let mut out = FixedString::empty();
    let mut i = 0;
    while i < len {
        out.bytes[i] = buf[i];
        i += 1;
    }
    out.len = len;
    out
}

/// Returns true if a record matches the free-text query.
///
/// An empty query matches every record. Otherwise the query must appear
/// (case-insensitively) in the metadata, a tag, the creator, the status, or
/// the invoice id.
pub fn record_matches_query(record: &InvoiceSearchRecord, query: &SearchQuery) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = &query.text;
    if record.metadata.contains_ignore_case(q) {
        return true;
    }
    let mut i = 0;
    while i < record.tag_count {
        if record.tags[i].contains_ignore_case(q) {
            return true;
        }
        i += 1;
    }
    if record.creator.contains_ignore_case(q) {
        return true;
    }
    let status_str = FixedString::<MAX_QUERY_LEN>::from_str_truncated(record.status.as_str());
    if status_str.contains_ignore_case(q) {
        return true;
    }
    let id_str = format_u64(record.invoice_id);
    if id_str.contains_ignore_case(q) {
        return true;
    }
    false
}

/// Fixed-capacity search index.
#[derive(Clone, Debug)]
pub struct InvoiceSearchIndex {
    records: [Option<InvoiceSearchRecord>; MAX_SEARCH_RECORDS],
    len: usize,
}

impl InvoiceSearchIndex {
    /// Creates an empty index.
    pub fn new() -> Self {
        Self {
            records: [const { None }; MAX_SEARCH_RECORDS],
            len: 0,
        }
    }

    /// Returns the number of indexed records.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns true if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Inserts a record. Returns false if the index is full.
    pub fn insert(&mut self, record: InvoiceSearchRecord) -> bool {
        if self.len >= MAX_SEARCH_RECORDS {
            return false;
        }
        self.records[self.len] = Some(record);
        self.len += 1;
        true
    }

    /// Returns the record at `index`, if present.
    pub fn get(&self, index: usize) -> Option<&InvoiceSearchRecord> {
        if index >= self.len {
            return None;
        }
        self.records[index].as_ref()
    }

    /// Executes a search with the given query, filter, and pagination.
    pub fn search(
        &self,
        query: &SearchQuery,
        filter: &InvoiceSearchFilter,
        pagination: Pagination,
    ) -> SearchResult {
        // Collect matching hits into a fixed-capacity buffer.
        let mut scored: [SearchHit; MAX_SEARCH_RECORDS] = [const {
            SearchHit {
                invoice_id: 0,
                score: 0,
            }
        }; MAX_SEARCH_RECORDS];
        let mut scored_len = 0usize;

        let mut i = 0;
        while i < self.len {
            if let Some(record) = self.records[i].as_ref() {
                if filter.matches(record) && record_matches_query(record, query) {
                    let score = score_record(record, query);
                    scored[scored_len] = SearchHit {
                        invoice_id: record.invoice_id,
                        score,
                    };
                    scored_len += 1;
                }
            }
            i += 1;
        }

        // Sort by score descending, then invoice_id ascending.
        // Insertion sort keeps this heap-free and stable.
        let mut a = 1usize;
        while a < scored_len {
            let key = scored[a];
            let mut b = a;
            while b > 0 && hit_less(&scored[b - 1], &key) {
                scored[b] = scored[b - 1];
                b -= 1;
            }
            scored[b] = key;
            a += 1;
        }

        let total = scored_len;
        let limit = pagination.effective_limit();

        let mut hits: [SearchHit; MAX_PAGE_LIMIT] = [const {
            SearchHit {
                invoice_id: 0,
                score: 0,
            }
        }; MAX_PAGE_LIMIT];
        let mut hit_count = 0usize;

        if pagination.offset < total && limit > 0 {
            let mut idx = pagination.offset;
            while idx < total && hit_count < limit {
                hits[hit_count] = scored[idx];
                hit_count += 1;
                idx += 1;
            }
        }

        let has_more = pagination.offset.saturating_add(hit_count) < total;

        SearchResult {
            hits,
            hit_count,
            total,
            has_more,
        }
    }
}

impl Default for InvoiceSearchIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns true if `a` should sort after `b` (lower score, or equal score with
/// larger invoice_id).
fn hit_less(a: &SearchHit, b: &SearchHit) -> bool {
    if a.score != b.score {
        a.score < b.score
    } else {
        a.invoice_id > b.invoice_id
    }
}

/// Convenience function: searches a slice of records.
pub fn search_invoices(
    records: &[InvoiceSearchRecord],
    query: &SearchQuery,
    filter: &InvoiceSearchFilter,
    pagination: Pagination,
) -> SearchResult {
    let mut index = InvoiceSearchIndex::new();
    let mut i = 0;
    while i < records.len() && i < MAX_SEARCH_RECORDS {
        index.insert(records[i].clone());
        i += 1;
    }
    index.search(query, filter, pagination)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_records() -> [InvoiceSearchRecord; 5] {
        [
            InvoiceSearchRecord::new(1, "alice", InvoiceStatus::Paid, 100, 1_000)
                .with_metadata("office supplies")
                .with_tag("supplies"),
            InvoiceSearchRecord::new(2, "bob", InvoiceStatus::Pending, 250, 2_000)
                .with_metadata("cloud hosting")
                .with_tag("hosting"),
            InvoiceSearchRecord::new(3, "alice", InvoiceStatus::Pending, 500, 3_000)
                .with_metadata("office furniture")
                .with_tag("furniture"),
            InvoiceSearchRecord::new(4, "carol", InvoiceStatus::Paid, 750, 4_000)
                .with_metadata("consulting services")
                .with_tag("consulting"),
            InvoiceSearchRecord::new(5, "dave", InvoiceStatus::Overdue, 1_000, 5_000)
                .with_metadata("office supplies")
                .with_tag("supplies"),
        ]
    }

    #[test]
    fn test_basic_query_match() {
        let records = sample_records();
        let query = SearchQuery::new("office");
        let filter = InvoiceSearchFilter::new();
        let result = search_invoices(&records, &query, &filter, Pagination::new(0, 10));

        assert_eq!(result.total, 3);
        assert_eq!(result.hit_count, 3);
        let ids: [u64; 3] = [
            result.hits()[0].invoice_id,
            result.hits()[1].invoice_id,
            result.hits()[2].invoice_id,
        ];
        assert!(ids.contains(&1));
        assert!(ids.contains(&3));
        assert!(ids.contains(&5));
    }

    #[test]
    fn test_creator_filter() {
        let records = sample_records();
        let query = SearchQuery::empty();
        let filter = InvoiceSearchFilter::new().with_creator("alice");
        let result = search_invoices(&records, &query, &filter, Pagination::new(0, 10));

        assert_eq!(result.total, 2);
        assert_eq!(result.hits()[0].invoice_id, 1);
        assert_eq!(result.hits()[1].invoice_id, 3);
    }

    #[test]
    fn test_status_filter() {
        let records = sample_records();
        let query = SearchQuery::empty();
        let filter = InvoiceSearchFilter::new().with_status(InvoiceStatus::Pending);
        let result = search_invoices(&records, &query, &filter, Pagination::new(0, 10));

        assert_eq!(result.total, 2);
        assert_eq!(result.hits()[0].invoice_id, 2);
        assert_eq!(result.hits()[1].invoice_id, 3);
    }

    #[test]
    fn test_amount_range_filter() {
        let records = sample_records();
        let query = SearchQuery::empty();
        let filter = InvoiceSearchFilter::new()
            .with_min_amount(250)
            .with_max_amount(750);
        let result = search_invoices(&records, &query, &filter, Pagination::new(0, 10));

        assert_eq!(result.total, 3);
        let ids: [u64; 3] = [
            result.hits()[0].invoice_id,
            result.hits()[1].invoice_id,
            result.hits()[2].invoice_id,
        ];
        assert!(ids.contains(&2));
        assert!(ids.contains(&3));
        assert!(ids.contains(&4));
    }

    #[test]
    fn test_date_range_filter() {
        let records = sample_records();
        let query = SearchQuery::empty();
        let filter = InvoiceSearchFilter::new()
            .with_min_date(2_000)
            .with_max_date(4_000);
        let result = search_invoices(&records, &query, &filter, Pagination::new(0, 10));

        assert_eq!(result.total, 3);
        let ids: [u64; 3] = [
            result.hits()[0].invoice_id,
            result.hits()[1].invoice_id,
            result.hits()[2].invoice_id,
        ];
        assert!(ids.contains(&2));
        assert!(ids.contains(&3));
        assert!(ids.contains(&4));
    }

    #[test]
    fn test_pagination_boundaries() {
        let records = sample_records();
        let query = SearchQuery::empty();
        let filter = InvoiceSearchFilter::new();

        // First page of 2.
        let page1 = search_invoices(&records, &query, &filter, Pagination::new(0, 2));
        assert_eq!(page1.total, 5);
        assert_eq!(page1.hit_count, 2);
        assert!(page1.has_more);
        assert_eq!(page1.hits()[0].invoice_id, 1);
        assert_eq!(page1.hits()[1].invoice_id, 2);

        // Second page of 2.
        let page2 = search_invoices(&records, &query, &filter, Pagination::new(2, 2));
        assert_eq!(page2.total, 5);
        assert_eq!(page2.hit_count, 2);
        assert!(page2.has_more);
        assert_eq!(page2.hits()[0].invoice_id, 3);
        assert_eq!(page2.hits()[1].invoice_id, 4);

        // Final page of 1.
        let page3 = search_invoices(&records, &query, &filter, Pagination::new(4, 2));
        assert_eq!(page3.total, 5);
        assert_eq!(page3.hit_count, 1);
        assert!(!page3.has_more);
        assert_eq!(page3.hits()[0].invoice_id, 5);

        // Offset beyond total yields empty page.
        let page4 = search_invoices(&records, &query, &filter, Pagination::new(10, 2));
        assert_eq!(page4.total, 5);
        assert_eq!(page4.hit_count, 0);
        assert!(!page4.has_more);
    }

    #[test]
    fn test_ranking_order_and_empty_results() {
        let records = sample_records();

        // Exact tag match ("supplies") should outrank substring metadata match.
        let query = SearchQuery::new("supplies");
        let filter = InvoiceSearchFilter::new();
        let result = search_invoices(&records, &query, &filter, Pagination::new(0, 10));
        assert_eq!(result.total, 2);
        // Both records 1 and 5 have exact tag + metadata substring; tie-break by id.
        assert_eq!(result.hits()[0].invoice_id, 1);
        assert_eq!(result.hits()[1].invoice_id, 5);
        assert!(result.hits()[0].score > 0);

        // Exact metadata match should outrank creator match.
        let query2 = SearchQuery::new("cloud hosting");
        let result2 = search_invoices(&records, &query2, &filter, Pagination::new(0, 10));
        assert_eq!(result2.total, 1);
        assert_eq!(result2.hits()[0].invoice_id, 2);

        // Empty results for a non-matching query.
        let query3 = SearchQuery::new("nonexistent-term");
        let result3 = search_invoices(&records, &query3, &filter, Pagination::new(0, 10));
        assert_eq!(result3.total, 0);
        assert_eq!(result3.hit_count, 0);
        assert!(!result3.has_more);
    }
}