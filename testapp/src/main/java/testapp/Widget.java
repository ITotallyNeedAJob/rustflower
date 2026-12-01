package testapp;

import java.util.List;

/** Records carry four correlated Signature attributes that can be desynchronized. */
public record Widget<T extends Number>(String name, List<T> values, T head) {
}
