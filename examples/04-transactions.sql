-- 04-transactions.sql
--
-- `Postr.transaction` behaves like an internal PostgreSQL savepoint.

CREATE EXTENSION IF NOT EXISTS postr;

DROP FUNCTION IF EXISTS public.ruby_transaction_demo();

CREATE FUNCTION public.ruby_transaction_demo()
RETURNS jsonb
LANGUAGE ruby
AS $ruby$
  def call
    Postr.exec("CREATE TEMP TABLE IF NOT EXISTS postr_tx_log(value text)")
    Postr.exec("TRUNCATE postr_tx_log")
    Postr.exec("INSERT INTO postr_tx_log(value) VALUES ($1)", "outer")

    rolled_back = nil
    begin
      Postr.transaction do
        Postr.exec("INSERT INTO postr_tx_log(value) VALUES ($1)", "inner")
        raise "boom"
      end
    rescue => error
      rolled_back = error.message
    end

    committed = Postr.transaction do
      Postr.exec("INSERT INTO postr_tx_log(value) VALUES ($1)", "committed")
      "done"
    end

    {
      rolled_back: rolled_back,
      committed: committed,
      rows: Postr.select("SELECT value FROM postr_tx_log ORDER BY value").map { |row| row["value"] }
    }
  end
$ruby$;

SELECT public.ruby_transaction_demo();
