class CreateMcpTokens < ActiveRecord::Migration[8.1]
  def change
    create_table :mcp_tokens do |t|
      t.string :token_digest, null: false, index: {unique: true}
      t.string :session_id, null: false, index: true
      t.string :compartment, null: false, index: true
      t.string :toolkit, null: false
      t.string :connection_name, null: false
      t.string :upstream_url, null: false
      t.text :allowed_tools_json, null: false
      t.text :forbidden_tools_json, null: false
      t.datetime :expires_at, null: false
      t.datetime :revoked_at
      t.timestamps
    end

    add_index :mcp_tokens, [:session_id, :toolkit]
  end
end
