class CreatePreviewGrants < ActiveRecord::Migration[8.1]
  def change
    create_table :preview_grants do |t|
      t.string :preview_id, null: false, index: {unique: true}
      t.string :sandbox_id, null: false, index: true
      t.string :launch_digest, null: false
      t.string :gateway_digest, null: false
      t.string :lease_digest, null: false, index: {unique: true}
      t.integer :port, null: false
      t.integer :issued_at, null: false
      t.integer :expires_at, null: false
      t.datetime :revoked_at
      t.timestamps
    end
  end
end
