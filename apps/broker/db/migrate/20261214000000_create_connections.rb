class CreateConnections < ActiveRecord::Migration[8.1]
  def change
    create_table :connections do |t|
      t.string :name, null: false, index: {unique: true}
      t.string :compartment, null: false, index: true
      t.string :kind, null: false
      t.string :service, null: false
      t.text :metadata_json
      t.string :secret_digest
      t.datetime :revoked_at
      t.timestamps
    end

    add_check_constraint :connections,
      "kind IN ('oauth', 'github_app', 'static_token')",
      name: "connections_kind_allowed"
  end
end
