class CreateSandboxOperations < ActiveRecord::Migration[8.1]
  def change
    create_table :sandbox_operations do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :operation_id, null: false
      t.string :launch_digest, null: false
      t.string :project, null: false
      t.string :repository, null: false
      t.string :compartment, null: false
      t.string :policy_revision, null: false
      t.string :sandbox_id
      t.string :status
      t.json :output
      t.timestamps

      t.index %i[owner broker_id operation_id], unique: true
      t.index %i[broker_id sandbox_id], unique: true
    end
  end
end
