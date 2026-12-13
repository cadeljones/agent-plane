class PlacementOperation < ActiveRecord::Base
  self.abstract_class = true

  def claim_dispatch
    now = Time.current
    self.dispatch_deadline = now + 35.seconds
    self.class.where(id: id, response_status: nil)
      .where("dispatch_deadline IS NULL OR dispatch_deadline <= ?", now)
      .update_all(dispatch_deadline: dispatch_deadline) == 1
  end

  def finish_dispatch(result = nil)
    changes = {dispatch_deadline: nil}
    if result && result.status < 500 && result.status != 429
      changes.merge!(response_status: result.status, response_body: result.body, response_content_type: result.content_type)
    end
    self.class.where(id: id, dispatch_deadline: dispatch_deadline).update_all(changes)
  end
end
