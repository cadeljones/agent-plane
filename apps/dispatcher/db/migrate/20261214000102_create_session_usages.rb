class CreateSessionUsages < ActiveRecord::Migration[8.1]
  def change
    create_table :session_usages do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :session_id, null: false
      t.bigint :input_tokens, null: false, default: 0
      t.bigint :output_tokens, null: false, default: 0
      t.bigint :cache_read_tokens, null: false, default: 0
      t.bigint :cost_usd_micros, null: false, default: 0
      t.timestamps
    end

    add_index :session_usages, %i[owner broker_id session_id], unique: true,
      name: "idx_session_usages_scope_session"
    add_check_constraint :session_usages,
      "input_tokens >= 0 AND output_tokens >= 0 AND cache_read_tokens >= 0 AND cost_usd_micros >= 0",
      name: "session_usages_non_negative"
  end
end
