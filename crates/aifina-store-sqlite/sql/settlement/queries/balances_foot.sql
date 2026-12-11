  AND av.code > ?7
GROUP BY av.code, e.book_code
ORDER BY av.code COLLATE BINARY ASC
LIMIT ?8;
