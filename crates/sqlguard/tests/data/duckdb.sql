-- 001
SELECT id, name, country FROM customers ORDER BY id LIMIT 10;
-- ===
-- 002
SELECT COUNT(*) AS total_orders, SUM(total_cents) AS gross_revenue FROM orders;
-- ===
-- 003
SELECT status, COUNT(*) AS cnt, AVG(total_cents) AS avg_total FROM orders GROUP BY status ORDER BY cnt DESC;
-- ===
-- 004
SELECT country, segment, COUNT(*) AS cust_count FROM customers GROUP BY ALL;
-- ===
-- 005
SELECT country, segment, COUNT(*) AS cust_count FROM customers GROUP BY country, segment ORDER BY ALL;
-- ===
-- 006
SELECT * EXCLUDE (email) FROM customers LIMIT 10;
-- ===
-- 007
SELECT * REPLACE (total_cents / 100.0 AS total_cents) FROM orders LIMIT 10;
-- ===
-- 008
SELECT DISTINCT ON (customer_id) customer_id, id AS latest_order_id, ordered_at FROM orders ORDER BY customer_id, ordered_at DESC;
-- ===
-- 009
SELECT o.id, c.name, o.total_cents FROM orders o INNER JOIN customers c ON o.customer_id = c.id ORDER BY o.id;
-- ===
-- 010
SELECT c.id, c.name, COALESCE(SUM(o.total_cents), 0) AS lifetime_spend FROM customers c LEFT JOIN orders o ON o.customer_id = c.id GROUP BY c.id, c.name;
-- ===
-- 011
SELECT p.category, SUM(oi.quantity * oi.unit_price_cents) AS category_revenue FROM order_items oi JOIN products p ON oi.product_id = p.id GROUP BY p.category;
-- ===
-- 012
SELECT o.id, o.total_cents - o.discount_cents AS net_cents FROM orders o WHERE o.total_cents > 1000 AND o.status <> 'cancelled';
-- ===
-- 013
SELECT id, name FROM customers WHERE email ILIKE '%@example.com' ORDER BY id;
-- ===
-- 014
SELECT id, name FROM customers WHERE regexp_matches(name, '^[A-Z]');
-- ===
-- 015
SELECT id, name FROM customers WHERE country IN ('US', 'VN', 'JP') AND segment IS NOT NULL;
-- ===
-- 016
SELECT id, ordered_at FROM orders WHERE total_cents BETWEEN 500 AND 50000 ORDER BY ordered_at DESC LIMIT 25 OFFSET 0;
-- ===
-- 017
SELECT id, total_cents, CASE WHEN total_cents >= 10000 THEN 'large' WHEN total_cents >= 2000 THEN 'medium' ELSE 'small' END AS tier FROM orders;
-- ===
-- 018
SELECT id, COALESCE(NULLIF(segment, ''), 'unknown') AS normalized_segment FROM customers;
-- ===
-- 019
SELECT DATE_TRUNC('month', ordered_at) AS month, COUNT(*) AS orders_cnt, SUM(total_cents) AS rev FROM orders GROUP BY 1 ORDER BY 1;
-- ===
-- 020
SELECT EXTRACT(YEAR FROM ordered_at) AS yr, EXTRACT(MONTH FROM ordered_at) AS mo, COUNT(*) AS cnt FROM orders GROUP BY 1, 2;
-- ===
-- 021
SELECT id, ordered_at + INTERVAL '7 days' AS due_at FROM orders LIMIT 5;
-- ===
-- 022
SELECT id, ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY ordered_at DESC) AS rn FROM orders QUALIFY rn = 1;
-- ===
-- 023
SELECT id, customer_id, total_cents, RANK() OVER (ORDER BY total_cents DESC) AS rnk, DENSE_RANK() OVER (ORDER BY total_cents DESC) AS drnk FROM orders;
-- ===
-- 024
SELECT id, customer_id, total_cents, SUM(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_spend FROM orders;
-- ===
-- 025
SELECT id, customer_id, ordered_at, LAG(ordered_at) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS prev_order_at, LEAD(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS next_total FROM orders;
-- ===
-- 026
SELECT id, customer_id, FIRST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS first_total, LAST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS last_total FROM orders;
-- ===
-- 027
SELECT id, total_cents, NTILE(4) OVER (ORDER BY total_cents) AS quartile FROM orders;
-- ===
-- 028
SELECT id, total_cents, PERCENT_RANK() OVER (ORDER BY total_cents) AS pct_rank, CUME_DIST() OVER (ORDER BY total_cents) AS cume_dist FROM orders;
-- ===
-- 029
SELECT id, total_cents, AVG(total_cents) OVER w AS avg_cust, COUNT(*) OVER w AS cnt_cust FROM orders WINDOW w AS (PARTITION BY customer_id ORDER BY ordered_at);
-- ===
-- 030
SELECT customer_id, COUNT(*) FILTER (WHERE status = 'paid') AS paid_orders, COUNT(*) FILTER (WHERE status = 'refunded') AS refunded_orders FROM orders GROUP BY customer_id;
-- ===
-- 031
SELECT category, PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY price_cents) AS median_price FROM products GROUP BY category;
-- ===
-- 032
SELECT STRING_AGG(name, ', ' ORDER BY name) AS names FROM customers GROUP BY country;
-- ===
-- 033
SELECT LIST(id ORDER BY id) AS order_ids FROM orders GROUP BY customer_id;
-- ===
-- 034
SELECT id, metadata_json->>'$.plan' AS plan_name, TRY_CAST(metadata_json->>'$.limits.seats' AS INTEGER) AS seats FROM customers;
-- ===
-- 035
SELECT id, extra_json->'$.shipping'->>'$.country' AS ship_country FROM orders;
-- ===
-- 036
SELECT id, json_extract_string(metadata_json, '$.plan') AS plan_str, json_type(metadata_json) AS kind FROM customers;
-- ===
-- 037
SELECT id, json_keys(metadata_json) AS keys_arr, json_valid(metadata_json) AS is_valid FROM customers;
-- ===
-- 038
SELECT json_object('customer_id', id, 'country', country) AS doc FROM customers LIMIT 10;
-- ===
-- 039
SELECT country, json_group_array(name) AS customer_names FROM customers GROUP BY country;
-- ===
-- 040
SELECT id, {'id': id, 'country': country, 'segment': segment} AS customer_struct FROM customers LIMIT 5;
-- ===
-- 041
SELECT id, MAP {'country': country, 'segment': COALESCE(segment, 'none')} AS meta_map FROM customers LIMIT 5;
-- ===
-- 042
SELECT id, LIST_TRANSFORM([1, 2, 3, 4], lambda x: x * 2) AS doubled FROM customers LIMIT 3;
-- ===
-- 043
SELECT id, LIST_FILTER([10, 20, 30, 40], lambda x: x > 15) AS filtered FROM customers LIMIT 3;
-- ===
-- 044
SELECT id, LIST_REDUCE([1, 2, 3, 4], lambda acc, x: acc + x) AS total FROM customers LIMIT 3;
-- ===
-- 045
WITH paid_orders AS (SELECT id, customer_id, total_cents FROM orders WHERE status = 'paid') SELECT c.country, SUM(po.total_cents) AS paid_rev FROM paid_orders po JOIN customers c ON po.customer_id = c.id GROUP BY c.country;
-- ===
-- 046
WITH cust_totals AS (SELECT customer_id, SUM(total_cents) AS total_spend FROM orders GROUP BY customer_id), ranked AS (SELECT customer_id, total_spend, RANK() OVER (ORDER BY total_spend DESC) AS rnk FROM cust_totals) SELECT * FROM ranked WHERE rnk <= 10;
-- ===
-- 047
WITH RECURSIVE nums AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM nums WHERE n < 10) SELECT n FROM nums;
-- ===
-- 048
WITH mat AS MATERIALIZED (SELECT customer_id, COUNT(*) AS cnt FROM orders GROUP BY customer_id) SELECT * FROM mat WHERE cnt > 0;
-- ===
-- 049
WITH tiers(tier_name, min_cents) AS (VALUES ('gold', 10000), ('silver', 1000)) SELECT o.id, t.tier_name FROM orders o JOIN tiers t ON o.total_cents >= t.min_cents;
-- ===
-- 050
SELECT id, name FROM customers WHERE EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = customers.id AND o.status = 'paid');
-- ===
-- 051
SELECT id, name FROM customers WHERE NOT EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = customers.id AND o.status = 'refunded');
-- ===
-- 052
SELECT id, total_cents FROM orders WHERE customer_id IN (SELECT id FROM customers WHERE country = 'US');
-- ===
-- 053
SELECT id, total_cents FROM orders WHERE total_cents > (SELECT AVG(total_cents) FROM orders);
-- ===
-- 054
SELECT c.id, sub.order_cnt FROM customers c LEFT JOIN LATERAL (SELECT COUNT(*) AS order_cnt FROM orders o WHERE o.customer_id = c.id) sub ON TRUE;
-- ===
-- 055
SELECT id, name FROM customers UNION BY NAME SELECT id, sku FROM products;
-- ===
-- 056
SELECT customer_id FROM orders WHERE status = 'paid' UNION ALL BY NAME SELECT customer_id FROM events WHERE event_type = 'checkout';
-- ===
-- 057
SELECT customer_id FROM orders INTERSECT SELECT customer_id FROM events;
-- ===
-- 058
SELECT id FROM customers EXCEPT SELECT customer_id FROM orders;
-- ===
-- 059
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY GROUPING SETS ((country, segment), (country), ());
-- ===
-- 060
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY ROLLUP (country, segment);
-- ===
-- 061
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY CUBE (country, segment);
-- ===
-- 062
SELECT g.generate_series AS n FROM GENERATE_SERIES(1, 5) AS g;
-- ===
-- 063
SELECT r.range AS n FROM RANGE(1, 10, 2) AS r;
-- ===
-- 064
SELECT u.val FROM UNNEST(['a', 'b', 'c']) AS u(val);
-- ===
-- 065
SELECT id, LOWER(TRIM(name)) AS clean_name, LENGTH(email) AS email_len FROM customers;
-- ===
-- 066
SELECT id, SUBSTRING(sku, 1, 3) AS sku_prefix, STRPOS(sku, '-') AS dash_pos FROM products;
-- ===
-- 067
SELECT id, SPLIT_PART(email, '@', 2) AS email_domain FROM customers;
-- ===
-- 068
SELECT id, REGEXP_REPLACE(sku, '[^A-Za-z0-9]', '-', 'g') AS clean_sku FROM products;
-- ===
-- 069
SELECT id, ROUND(total_cents / 100.0, 2) AS dollars, CEIL(total_cents / 100.0) AS ceil_dollars, FLOOR(total_cents / 100.0) AS floor_dollars FROM orders;
-- ===
-- 070
SELECT id, total_cents // 100 AS whole_dollars, total_cents % 100 AS rem_cents FROM orders;
-- ===
-- 071
SELECT id, ABS(total_cents - discount_cents) AS abs_net, GREATEST(total_cents, 0) AS non_neg, LEAST(discount_cents, total_cents) AS capped_disc FROM orders;
-- ===
-- 072
SELECT metric_date, country, revenue_cents, AVG(revenue_cents) OVER (PARTITION BY country ORDER BY metric_date ROWS BETWEEN 6 PRECEDING AND CURRENT ROW) AS ma7_revenue FROM daily_metrics;
-- ===
-- 073
SELECT metric_date, SUM(revenue_cents) AS day_rev, SUM(SUM(revenue_cents)) OVER (ORDER BY metric_date) AS cum_rev FROM daily_metrics GROUP BY metric_date ORDER BY metric_date;
-- ===
-- 074
SELECT metric_date, country, revenue_cents, revenue_cents::DOUBLE / NULLIF(SUM(revenue_cents) OVER (PARTITION BY metric_date), 0) AS country_share FROM daily_metrics;
-- ===
-- 075
SELECT id, CAST(total_cents AS DECIMAL(12, 2)) / 100 AS amount FROM orders;
-- ===
-- 076
SELECT id, DATE '2026-01-01' AS epoch_start, TIMESTAMP '2026-01-01 00:00:00' AS ts_start FROM orders LIMIT 1;
-- ===
-- 077
SELECT id FROM orders WHERE ordered_at >= CURRENT_TIMESTAMP - INTERVAL '30 days';
-- ===
-- 078
SELECT id, STRFTIME(ordered_at, '%Y-%m-%d') AS day_str FROM orders LIMIT 10;
-- ===
-- 079
SELECT CURRENT_DATE AS today, CURRENT_TIMESTAMP AS now_ts;
-- ===
-- 080
SELECT id, SHA256(email) AS email_hash FROM customers;
-- ===
-- 081
SELECT COUNT(DISTINCT customer_id) AS unique_buyers, COUNT(*) AS total_orders FROM orders;
-- ===
-- 082
SELECT APPROX_COUNT_DISTINCT(customer_id) AS approx_buyers FROM orders;
-- ===
-- 083
SELECT STDDEV_POP(total_cents) AS std_pop, VAR_SAMP(total_cents) AS var_samp FROM orders;
-- ===
-- 084
SELECT ARG_MAX(id, total_cents) AS top_order_id, ARG_MIN(id, total_cents) AS min_order_id FROM orders;
-- ===
-- 085
SELECT orders.id, ordered_at IS DISTINCT FROM NULL AS has_date, segment IS NOT DISTINCT FROM 'enterprise' AS is_ent FROM customers JOIN orders ON orders.customer_id = customers.id;
-- ===
-- 086
SELECT o.id, o.total_cents FROM orders o TABLESAMPLE BERNOULLI (50 PERCENT);
-- ===
-- 087
SELECT c.id, c.name FROM customers c SEMI JOIN orders o ON c.id = o.customer_id;
-- ===
-- 088
SELECT c.id, c.name FROM customers c ANTI JOIN orders o ON c.id = o.customer_id;
-- ===
-- 089
SELECT o.id, e.event_type FROM orders o JOIN events e USING (customer_id) ORDER BY o.id;
-- ===
-- 090
FROM customers SELECT id, name, country WHERE country = 'US' ORDER BY id LIMIT 10;
-- ===
-- 091
FROM orders SELECT status, COUNT(*) AS cnt GROUP BY status;
-- ===
-- 092
SELECT * FROM (SELECT country, status, total_cents FROM orders JOIN customers ON orders.customer_id = customers.id) PIVOT (SUM(total_cents) FOR status IN ('paid', 'pending'));
-- ===
-- 093
SELECT * FROM daily_metrics UNPIVOT (val FOR metric_name IN (revenue_cents, orders_count));
-- ===
-- 094
SELECT a.id AS cust_a, b.id AS cust_b FROM customers a CROSS JOIN customers b WHERE a.id < b.id;
-- ===
-- 095
SELECT o.id, oi.quantity FROM orders o FULL OUTER JOIN order_items oi ON oi.order_id = o.id;
-- ===
-- 096
SELECT c.country, COUNT(DISTINCT o.id) AS orders_cnt, COALESCE(SUM(oi.quantity * oi.unit_price_cents), 0) AS items_rev FROM customers c LEFT JOIN orders o ON o.customer_id = c.id LEFT JOIN order_items oi ON oi.order_id = o.id GROUP BY c.country ORDER BY items_rev DESC NULLS LAST;
-- ===
-- 097
SELECT e.event_type, COUNT(*) AS cnt, COUNT(*) FILTER (WHERE e.payload_json->>'$.source' = 'web') AS web_cnt FROM events e GROUP BY e.event_type HAVING COUNT(*) > 0;
-- ===
-- 098
SELECT id, (SELECT COUNT(*) FROM order_items oi WHERE oi.order_id = o.id) AS line_items FROM orders o ORDER BY line_items DESC, id ASC;
-- ===
-- 099
SELECT p.id, p.sku, COALESCE(SUM(oi.quantity), 0) AS units_sold FROM products p LEFT JOIN order_items oi ON oi.product_id = p.id GROUP BY p.id, p.sku;
-- ===
-- 100
SELECT id, name FROM customers WHERE (country, segment) IN (('US', 'enterprise'), ('VN', 'startup'));
-- ===
-- 101
SELECT id, name FROM customers WHERE id BETWEEN 1 AND 100 ORDER BY id FETCH FIRST 10 ROWS ONLY;
-- ===
-- 102
SELECT id, [10, 20, 30][1] AS first_elem, [10, 20, 30][1:2] AS slice_elems FROM customers LIMIT 3;
-- ===
-- 103
SELECT id, COLUMNS('.*_cents') FROM orders LIMIT 5;
-- ===
-- 104
SELECT country, HISTOGRAM(total_cents) AS hist FROM orders JOIN customers ON orders.customer_id = customers.id GROUP BY country;
-- ===
-- 105
SELECT country, MEDIAN(total_cents) AS med_total, QUANTILE_CONT(total_cents, 0.95) AS p95_total FROM orders JOIN customers ON orders.customer_id = customers.id GROUP BY country;
