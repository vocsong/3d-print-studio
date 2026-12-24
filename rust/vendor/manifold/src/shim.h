#pragma once

#include <cstdint>
#include <memory>

#include "manifold/manifold.h"
#include "rust/cxx.h"

namespace studio {

// A finished solid. Manifold puts work off until the result is needed, so every function that
// makes one finishes the work first. That way a failure is reported by the step that caused it.
class Shape {
 public:
  explicit Shape(manifold::Manifold solid);
  bool is_empty() const;
  double volume() const;
  size_t triangle_count() const;

  manifold::Manifold solid;
};

struct Halves;
struct Outlines;
struct Triangles;

std::unique_ptr<Shape> from_mesh(rust::Slice<const float> vertices,
                                 rust::Slice<const uint32_t> triangles);
Triangles to_mesh(const Shape& shape);
std::unique_ptr<Shape> simplify(const Shape& shape, double tolerance);
Halves split(const Shape& shape, double x, double y, double z, double offset);
Outlines slice(const Shape& shape, double height);
std::unique_ptr<Shape> cuboid(double x, double y, double z);
std::unique_ptr<Shape> cylinder(double height, double radius, int32_t sides);
std::unique_ptr<Shape> sphere(double radius, int32_t sides);
// Twelve numbers: three columns that turn and stretch, then one that moves.
std::unique_ptr<Shape> transform(const Shape& shape,
                                 rust::Slice<const double> columns);

class Batch {
 public:
  void add(const Shape& shape);
  std::unique_ptr<Shape> join() const;
  std::unique_ptr<Shape> subtract() const;
  std::unique_ptr<Shape> intersect() const;

 private:
  std::vector<manifold::Manifold> solids;
};

std::unique_ptr<Batch> new_batch();

}  // namespace studio
