class CreateWorkspaceReceipts < ActiveRecord::Migration[8.1]
  def change
    create_table :workspace_receipts, id: false do |t|
      t.string :proof_digest, primary_key: true, null: false
      t.string :operation_id, null: false
      t.integer :expires_at, null: false, index: true
    end
  end
end
