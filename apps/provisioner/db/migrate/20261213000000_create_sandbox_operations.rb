class CreateSandboxOperations < ActiveRecord::Migration[8.1]
  def change
    create_table :sandbox_operations do |t|
      t.string :operation_id, null: false, index: {unique: true}
      t.string :sandbox_id, null: false, index: {unique: true}
      t.string :runtime_id, null: false
      t.string :lease_digest, null: false
      t.integer :response_status
      t.binary :response_body
      t.string :response_content_type
    end
  end
end
