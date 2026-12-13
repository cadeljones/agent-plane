class CreatePreviewOperations < ActiveRecord::Migration[8.1]
  def change
    create_table :preview_operations do |t|
      t.references :sandbox_operation, null: false
      t.string :preview_id, null: false, index: {unique: true}
      t.string :launch_digest, null: false
      t.integer :port, null: false
      t.integer :expires_at
      t.datetime :revoked_at
      t.timestamps
    end
  end
end
