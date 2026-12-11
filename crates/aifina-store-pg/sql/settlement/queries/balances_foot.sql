  AND av.code COLLATE "C" > $7::TEXT
GROUP BY av.code, e.book_code
ORDER BY av.code COLLATE "C" ASC
LIMIT $8;
